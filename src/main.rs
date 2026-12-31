#![windows_subsystem = "windows"]
mod audio;
mod engine;
mod glass;
mod windows_list;

use audio::Source;
use eframe::egui::{self, Color32, FontFamily, RichText, Rounding, Stroke};
use global_hotkey::{hotkey::{Code, HotKey, Modifiers}, GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::sync::{atomic::{AtomicU32, AtomicU64, Ordering::Relaxed}, Arc};
use windows_list::Window;

const ACCENT: Color32 = Color32::from_rgb(234, 76, 111);
const MUTED: Color32 = Color32::from_rgb(175, 170, 178);

struct App {
    shared: Arc<engine::Shared>,
    session: Option<engine::Session>,
    preview: Option<egui::TextureHandle>,
    logo: egui::TextureHandle,
    per_app: bool,
    window: Option<Window>,
    windows: Vec<Window>,
    mic_on: bool,
    mic: String,
    mics: Vec<String>,
    _hotkeys: Option<GlobalHotKeyManager>,
}

fn tint(a: u8) -> Color32 { Color32::from_white_alpha(a) }

fn card<R>(ui: &mut egui::Ui, body: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let r = egui::Frame::none().fill(tint(9)).stroke(Stroke::new(1.0, tint(18))).rounding(16.0).inner_margin(14.0)
        .show(ui, |ui| { ui.set_width(ui.available_width()); body(ui) }).inner;
    ui.add_space(8.0);
    r
}

fn button(ui: &mut egui::Ui, text: &str, width: f32, primary: bool) -> bool {
    let text = RichText::new(text).color(Color32::WHITE);
    let b = egui::Button::new(text).fill(if primary { ACCENT } else { tint(24) }).rounding(99.0).min_size(egui::vec2(width, 38.0));
    ui.add(b).clicked()
}

fn segmented(ui: &mut egui::Ui, value: &mut bool, names: [&str; 2]) -> bool {
    let before = *value;
    ui.columns(2, |c| for (i, ui) in c.iter_mut().enumerate() {
        let on = *value == (i == 1);
        let text = RichText::new(names[i]).color(Color32::WHITE);
        let b = egui::Button::new(text).fill(if on { ACCENT } else { tint(24) }).rounding(99.0);
        if ui.add_sized([ui.available_width(), 34.0], b).clicked() { *value = i == 1; }
    });
    before != *value
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert("inter".into(), egui::FontData::from_static(include_bytes!("../assets/Inter-Regular.ttf")));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "inter".into());
        cc.egui_ctx.set_fonts(fonts);
        let mut v = egui::Visuals::dark();
        v.override_text_color = Some(Color32::from_rgb(242, 238, 242));
        v.selection.bg_fill = ACCENT;
        v.slider_trailing_fill = true;
        v.window_fill = Color32::from_rgb(36, 32, 38);
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] { w.rounding = Rounding::same(10.0); }
        cc.egui_ctx.set_visuals(v);
        if let Ok(RawWindowHandle::Win32(h)) = cc.window_handle().map(|h| h.as_raw()) {
            glass::set_blur(h.hwnd.get(), true);
            glass::round_corners(h.hwnd.get());
        }
        let png = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).expect("valid icon");
        let image = egui::ColorImage::from_rgba_unmultiplied([png.width as usize, png.height as usize], &png.rgba);
        let logo = cc.egui_ctx.load_texture("logo", image, egui::TextureOptions::LINEAR);

        let shared = Arc::new(engine::Shared { status: Default::default(), seconds: AtomicU32::new(30), fps: AtomicU32::new(60), rec_from: AtomicU64::new(u64::MAX) });
        let hotkeys = GlobalHotKeyManager::new().ok();
        let key = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyS);
        if !hotkeys.as_ref().is_some_and(|m| m.register(key).is_ok()) {
            shared.say("Ctrl+Alt+S is used by another app");
        }
        // Saving happens here so the hotkey works while the window is minimized.
        let s = shared.clone();
        std::thread::spawn(move || {
            while let Ok(e) = GlobalHotKeyEvent::receiver().recv() {
                if e.state == HotKeyState::Pressed { engine::save_clip(&s); }
            }
        });
        let mics = audio::microphones();
        let mut app = Self { shared, session: None, preview: None, logo, per_app: false, window: None,
            windows: windows_list::list(), mic_on: false, mic: mics.first().cloned().unwrap_or_default(), mics, _hotkeys: hotkeys };
        app.restart(&cc.egui_ctx, false);
        app
    }

    fn restart(&mut self, ctx: &egui::Context, buffer: bool) {
        self.session = None;
        self.preview = None;
        self.shared.rec_from.store(u64::MAX, Relaxed);
        let window = if self.per_app { self.window.as_ref() } else { None };
        if self.per_app && window.is_none() { return }
        let sources = buffer.then(|| {
            let mut s = vec![window.map_or(Source::System, |w| Source::App(w.pid))];
            if self.mic_on { s.push(Source::Mic(self.mic.clone())) }
            s
        });
        match engine::start(window.map(|w| w.handle), sources, self.shared.clone(), ctx.clone()) {
            Ok(s) => { self.session = Some(s); self.shared.say(if buffer { "Replay buffer on" } else { "Ready" }); }
            Err(e) => self.shared.say(e),
        }
    }
}

impl eframe::App for App {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] { [0.0; 4] }

    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
        if let Some(rgba) = self.session.as_ref().and_then(|s| s.frame.lock().unwrap().take()) {
            let image = egui::ColorImage::from_rgba_unmultiplied([engine::W, engine::H], &rgba);
            match &mut self.preview {
                Some(t) => t.set(image, egui::TextureOptions::LINEAR),
                None => self.preview = Some(ctx.load_texture("preview", image, egui::TextureOptions::LINEAR)),
            }
        }
        let on = self.session.as_ref().is_some_and(|s| s.recording_buffer && s.alive.load(Relaxed));
        let rec = self.shared.rec_from.load(Relaxed) != u64::MAX;
        let base = egui::Frame::none().fill(Color32::from_rgba_unmultiplied(24, 20, 26, 185)).inner_margin(18.0);
        egui::CentralPanel::default().frame(base).show(ctx, |ui| {
            let bar = egui::Rect::from_min_size(ui.min_rect().min, egui::vec2(ui.available_width(), 32.0));
            if ui.interact(bar, ui.id().with("drag"), egui::Sense::drag()).drag_started() {
                ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
            }
            ui.horizontal(|ui| {
                ui.image((self.logo.id(), egui::vec2(28.0, 28.0)));
                ui.label(RichText::new("Klip").size(20.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(" × ").clicked() { ctx.send_viewport_cmd(egui::ViewportCommand::Close); }
                    if ui.button(" — ").clicked() { ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)); }
                });
            });
            ui.add_space(12.0);
            ui.horizontal_top(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(560.0);
                    let (rect, _) = ui.allocate_exact_size(egui::vec2(560.0, 315.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, 16.0, Color32::from_black_alpha(130));
                    if let Some(t) = &self.preview {
                        egui::Image::new((t.id(), rect.size())).rounding(16.0).paint_at(ui, rect);
                    } else {
                        let msg = if self.per_app && self.window.is_none() { "Choose an app to preview" } else { "Waiting for video…" };
                        ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, msg, egui::FontId::proportional(15.0), MUTED);
                    }
                    if rec { ui.painter().circle_filled(rect.left_top() + egui::vec2(18.0, 18.0), 7.0, ACCENT); }
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if button(ui, if on { "Turn off buffer" } else { "Start buffer" }, 180.0, !on) { self.restart(ctx, !on); }
                        // Record works on its own: it starts the buffer first when needed.
                        if button(ui, if rec { "Stop and save" } else { "Record" }, 180.0, rec) {
                            if !on { self.restart(ctx, true); }
                            if self.session.as_ref().is_some_and(|s| s.recording_buffer) { engine::toggle_record(&self.shared); }
                        }
                        ui.add_enabled_ui(on, |ui| {
                            if button(ui, "Save clip", 180.0, on) { engine::save_clip(&self.shared); }
                        });
                    });
                    let status = self.shared.status.lock().unwrap().clone();
                    ui.label(RichText::new(status).color(MUTED));
                });
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    let mut changed = false;
                    ui.add_enabled_ui(!on, |ui| {
                        card(ui, |ui| {
                            ui.label("Capture");
                            if segmented(ui, &mut self.per_app, ["Full screen", "One app"]) {
                                self.windows = windows_list::list();
                                changed = true;
                            }
                            if self.per_app {
                                let text = self.window.as_ref().map_or("Choose app".to_string(), |w| w.title.clone());
                                let combo = egui::ComboBox::from_id_salt("app").width(ui.available_width()).truncate().selected_text(text)
                                    .show_ui(ui, |ui| for w in &self.windows {
                                        changed |= ui.selectable_value(&mut self.window, Some(w.clone()), &w.title).changed();
                                    });
                                if combo.response.clicked() { self.windows = windows_list::list(); }
                                ui.label(RichText::new("Records that window and only its sound.").color(MUTED).size(12.0));
                            }
                        });
                        card(ui, |ui| {
                            ui.label("Frame rate");
                            let mut fps = self.shared.fps.load(Relaxed);
                            ui.horizontal(|ui| for n in [30, 60, 120] {
                                if button(ui, &format!("{n} fps"), 72.0, fps == n) { fps = n; }
                            });
                            changed |= self.shared.fps.swap(fps, Relaxed) != fps;
                        });
                        card(ui, |ui| {
                            ui.checkbox(&mut self.mic_on, "Record microphone");
                            ui.add_enabled_ui(self.mic_on, |ui| {
                                egui::ComboBox::from_id_salt("mic").width(ui.available_width()).truncate().selected_text(self.mic.clone())
                                    .show_ui(ui, |ui| for m in &self.mics { ui.selectable_value(&mut self.mic, m.clone(), m); });
                            });
                        });
                    });
                    card(ui, |ui| {
                        ui.label("Replay length");
                        let mut s = self.shared.seconds.load(Relaxed);
                        ui.add(egui::Slider::new(&mut s, 5..=engine::MAX_SECONDS).suffix(" s"));
                        self.shared.seconds.store(s, Relaxed);
                        ui.label(RichText::new("Save with Ctrl + Alt + S").color(MUTED).size(12.0));
                    });
                    if changed { self.restart(ctx, false); }
                });
            });
        });
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([900.0, 540.0]).with_resizable(false)
            .with_decorations(false).with_transparent(true)
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).expect("valid icon")),
        ..Default::default()
    };
    eframe::run_native("Klip", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
