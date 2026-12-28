#![windows_subsystem = "windows"]
mod audio;
mod engine;
#[allow(dead_code)]
mod glass;

use audio::Source;
use eframe::egui::{self, Color32, FontFamily, RichText, Rounding, Stroke};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use global_hotkey::{hotkey::{Code, HotKey, Modifiers}, GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::sync::{atomic::{AtomicBool, Ordering::Relaxed}, mpsc::{channel, Sender}, Arc};

// palette from FPS Pacer theme.rs
const BLUE: Color32 = Color32::from_rgb(0, 102, 204);
const SKY: Color32 = Color32::from_rgb(41, 151, 255);
const INK: Color32 = Color32::from_rgb(29, 29, 31);
const PAGE: Color32 = Color32::from_rgb(22, 22, 23);
const MUTED: Color32 = Color32::from_rgb(160, 160, 166);

fn hairline() -> Stroke { Stroke::new(1.0, Color32::from_white_alpha(20)) }
fn bold(text: &str, size: f32) -> RichText { RichText::new(text).size(size).family(FontFamily::Name("bold".into())).color(Color32::WHITE) }

struct App {
    logo: egui::TextureHandle,
    shared: Arc<engine::Shared>,
    worker: Sender<Option<Vec<Source>>>,
    seconds: u32,
    per_app: bool,
    app: Option<(u32, String)>,
    apps: Vec<(u32, String)>,
    mic_on: bool,
    mic: String,
    mics: Vec<String>,
    _hotkeys: Option<GlobalHotKeyManager>,
}

fn apps() -> Vec<(u32, String)> {
    let sys = sysinfo::System::new_all();
    let mut list: Vec<(u32, String)> = sys.processes().iter().filter_map(|(pid, p)| {
        let exe = p.exe()?;
        if exe.starts_with(r"C:\Windows") { return None }
        // parent process of each app only
        let parent = p.parent().and_then(|id| sys.process(id));
        if parent.is_some_and(|x| x.name() == p.name()) { return None }
        Some((pid.as_u32(), p.name().to_string_lossy().into_owned()))
    }).collect();
    list.sort_by_key(|a| a.1.to_lowercase());
    list
}

// filled pill that shrinks while pressed, as in FPS Pacer
fn pill(ui: &mut egui::Ui, text: &str) -> bool {
    let sense = if ui.is_enabled() { egui::Sense::click() } else { egui::Sense::hover() };
    let (rect, r) = ui.allocate_exact_size(egui::vec2(150.0, 36.0), sense);
    let rect = if r.is_pointer_button_down_on() { egui::Rect::from_center_size(rect.center(), rect.size() * 0.95) } else { rect };
    let fill = if !ui.is_enabled() { Color32::from_rgb(50, 50, 52) } else if r.hovered() { Color32::from_rgb(30, 120, 210) } else { BLUE };
    ui.painter().rect_filled(rect, rect.height() / 2.0, fill);
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(13.0), Color32::WHITE);
    r.clicked()
}

fn card(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::none().fill(INK).stroke(hairline()).rounding(18.0).inner_margin(20.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(bold(title, 17.0));
        ui.add_space(8.0);
        body(ui);
    });
    ui.add_space(14.0);
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let mut fonts = egui::FontDefinitions::default();
        let fallback = fonts.families[&FontFamily::Proportional].clone();
        for (name, family, data) in [
            ("inter", FontFamily::Proportional, &include_bytes!("../assets/Inter-Regular.ttf")[..]),
            ("inter-bold", FontFamily::Name("bold".into()), &include_bytes!("../assets/Inter-SemiBold.ttf")[..]),
        ] {
            fonts.font_data.insert(name.into(), egui::FontData::from_static(data));
            let mut list = vec![name.to_string()];
            list.extend(fallback.iter().cloned());
            fonts.families.insert(family, list);
        }
        cc.egui_ctx.set_fonts(fonts);
        let mut v = egui::Visuals::dark();
        v.panel_fill = PAGE;
        v.window_fill = Color32::from_rgb(39, 39, 41);
        v.selection.bg_fill = BLUE;
        v.selection.stroke = Stroke::new(1.5, SKY);
        v.slider_trailing_fill = true;
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active] { w.rounding = Rounding::same(13.0); }
        cc.egui_ctx.set_visuals(v);
        if let Ok(RawWindowHandle::Win32(h)) = cc.window_handle().map(|h| h.as_raw()) { glass::round_corners(h.hwnd.get()); }
        let png = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).expect("valid icon");
        let image = egui::ColorImage::from_rgba_unmultiplied([png.width as usize, png.height as usize], &png.rgba);
        let logo = cc.egui_ctx.load_texture("logo", image, egui::TextureOptions::LINEAR);

        let shared = Arc::new(engine::Shared::default());
        shared.seconds.store(30, Relaxed);
        let hotkeys = GlobalHotKeyManager::new().ok();
        let key = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyS);
        if !hotkeys.as_ref().is_some_and(|m| m.register(key).is_ok()) {
            *shared.status.lock().unwrap() = "Hotkey Ctrl+Alt+S is used by another app".into();
        }
        let s = shared.clone();
        std::thread::spawn(move || {
            while let Ok(e) = GlobalHotKeyEvent::receiver().recv() {
                if e.state == HotKeyState::Pressed { s.clip.store(true, Relaxed); }
            }
        });
        let mics = audio::microphones();
        let worker = spawn_worker(shared.clone());
        Self { logo, shared, worker, seconds: 30, per_app: false, app: None,
            apps: apps(), mic_on: false, mic: mics.first().cloned().unwrap_or_default(), mics, _hotkeys: hotkeys }
    }

    fn toggle(&mut self) {
        if self.shared.running.load(Relaxed) {
            self.shared.busy.store(true, Relaxed);
            *self.shared.status.lock().unwrap() = "Stopping...".into();
            let _ = self.worker.send(None);
            return;
        }
        let mut sources = vec![];
        if !self.per_app { sources.push(Source::System) }
        else if let Some((pid, _)) = &self.app { sources.push(Source::App(*pid)) }
        if self.mic_on { sources.push(Source::Mic(self.mic.clone())) }
        self.shared.busy.store(true, Relaxed);
        *self.shared.status.lock().unwrap() = "Starting...".into();
        let _ = self.worker.send(Some(sources));
    }
}

// capture start/stop can block, so it never runs on the UI thread
fn spawn_worker(shared: Arc<engine::Shared>) -> Sender<Option<Vec<Source>>> {
    let (tx, rx) = channel::<Option<Vec<Source>>>();
    std::thread::spawn(move || {
        let mut control = None;
        let mut audio_stop = Arc::new(AtomicBool::new(false));
        let say = |text: String| *shared.status.lock().unwrap() = text;
        for command in rx {
            audio_stop.store(true, Relaxed);
            if let Some(c) = control.take() {
                if let Err(e) = engine::CaptureControl::stop(c) { say(format!("Stop failed: {e}")) } else { say(String::new()) }
            }
            shared.running.store(false, Relaxed);
            if let Some(sources) = command {
                audio_stop = Default::default();
                shared.clip.store(false, Relaxed);
                shared.record.store(false, Relaxed);
                shared.frames.store(0, Relaxed);
                *shared.queues.lock().unwrap() = sources.into_iter()
                    .map(|s| audio::spawn(s, audio_stop.clone(), shared.status.clone())).collect();
                match engine::start(shared.clone()) {
                    Ok(c) => { control = Some(c); shared.running.store(true, Relaxed); say("Buffer on".into()) }
                    Err(e) => { audio_stop.store(true, Relaxed); say(e.to_string()) }
                }
            }
            shared.busy.store(false, Relaxed);
        }
    });
    tx
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
        let on = self.shared.running.load(Relaxed);
        egui::TopBottomPanel::top("nav").exact_height(46.0).show_separator_line(false)
            .frame(egui::Frame::none().fill(Color32::BLACK).inner_margin(egui::Margin::symmetric(16.0, 9.0)))
            .show(ctx, |ui| {
                let drag = ui.interact(ui.max_rect(), ui.id().with("drag"), egui::Sense::drag());
                if drag.drag_started() { ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag); }
                ui.horizontal_centered(|ui| {
                    ui.image((self.logo.id(), egui::vec2(24.0, 24.0)));
                    ui.label(bold("Klip", 14.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(" ✕ ").clicked() { ctx.send_viewport_cmd(egui::ViewportCommand::Close); }
                        if ui.button(" — ").clicked() { ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)); }
                    });
                });
            });
        egui::CentralPanel::default().frame(egui::Frame::none().fill(PAGE).inner_margin(22.0)).show(ctx, |ui| {
            ui.columns(2, |col| {
                    let ui = &mut col[0];
                    egui::Frame::none().fill(INK).stroke(hairline()).rounding(18.0).inner_margin(20.0).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(bold(if on { "Ready to clip." } else { "Capture your moment." }, 28.0));
                        let status = self.shared.status.lock().unwrap().clone();
                        ui.label(RichText::new(status).color(MUTED));
                        ui.add_space(12.0);
                        let busy = self.shared.busy.load(Relaxed);
                        if ui.add_enabled_ui(!busy, |ui| pill(ui, if on { "Turn off" } else { "Start buffer" })).inner { self.toggle() }
                        if on {
                            ui.add_space(8.0);
                            let rec = self.shared.record.load(Relaxed);
                            if pill(ui, if rec { "Stop & save" } else { "Record" }) { self.shared.record.store(!rec, Relaxed) }
                            ui.label(RichText::new(format!("Frames captured: {}", self.shared.frames.load(Relaxed))).color(MUTED));
                        }
                    });
                    ui.add_space(14.0);
                    card(ui, "Instant replay", |ui| {
                        ui.add(egui::Slider::new(&mut self.seconds, 5..=engine::MAX_SECONDS).suffix(" seconds"));
                        self.shared.seconds.store(self.seconds, Relaxed);
                        ui.label("Hotkey: Ctrl + Alt + S");
                        ui.add_space(8.0);
                        if ui.add_enabled_ui(on, |ui| pill(ui, "Save clip")).inner { self.shared.clip.store(true, Relaxed) }
                    });
                    let ui = &mut col[1];
                    ui.add_enabled_ui(!on, |ui| {
                        card(ui, "Audio", |ui| {
                            ui.horizontal(|ui| {
                                ui.selectable_value(&mut self.per_app, false, "All Windows audio");
                                ui.selectable_value(&mut self.per_app, true, "Single app");
                            });
                            if self.per_app {
                                let text = self.app.as_ref().map_or("Choose app", |a| a.1.as_str()).to_owned();
                                egui::ComboBox::from_id_salt("app").width(260.0).selected_text(text).show_ui(ui, |ui| {
                                    for a in &self.apps { ui.selectable_value(&mut self.app, Some(a.clone()), format!("{} ({})", a.1, a.0)); }
                                });
                                if ui.button("Refresh list").clicked() { self.apps = apps(); self.app = None; }
                            }
                        });
                        card(ui, "Microphone", |ui| {
                            ui.checkbox(&mut self.mic_on, "Record mic");
                            egui::ComboBox::from_id_salt("mic").width(260.0).selected_text(self.mic.clone()).show_ui(ui, |ui| {
                                for m in &self.mics { ui.selectable_value(&mut self.mic, m.clone(), m); }
                            });
                            if ui.button("Refresh devices").clicked() { self.mics = audio::microphones(); }
                        });
                    });
                    ui.label(RichText::new("Encoder: NVIDIA (H.264, 60 fps, 20 Mbps)").color(MUTED));
            });
        });
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([860.0, 560.0]).with_resizable(false).with_decorations(false)
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).expect("valid icon")),
        ..Default::default()
    };
    eframe::run_native("Klip", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
