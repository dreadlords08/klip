#![windows_subsystem = "windows"]
mod audio;
mod engine;

use audio::Source;
use eframe::egui::{self, Color32, RichText, Rounding, Stroke};
use global_hotkey::{hotkey::{Code, HotKey, Modifiers}, GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use std::sync::{atomic::{AtomicBool, Ordering::Relaxed}, Arc};

// token dari DESIGN.md
const BLUE: Color32 = Color32::from_rgb(0, 102, 204);
const INK: Color32 = Color32::from_rgb(29, 29, 31);
const PARCHMENT: Color32 = Color32::from_rgb(245, 245, 247);
const TILE: Color32 = Color32::from_rgb(39, 39, 41);
const HAIRLINE: Color32 = Color32::from_rgb(224, 224, 224);

struct App {
    shared: Arc<engine::Shared>,
    control: Option<Box<dyn FnOnce()>>,
    audio_stop: Arc<AtomicBool>,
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
        // hanya proses induk tiap aplikasi
        let parent = p.parent().and_then(|id| sys.process(id));
        if parent.is_some_and(|x| x.name() == p.name()) { return None }
        Some((pid.as_u32(), p.name().to_string_lossy().into_owned()))
    }).collect();
    list.sort_by_key(|a| a.1.to_lowercase());
    list
}

fn pill(ui: &mut egui::Ui, text: &str) -> bool {
    let b = egui::Button::new(RichText::new(text).size(17.0).color(Color32::WHITE))
        .fill(BLUE).rounding(Rounding::same(22.0)).min_size(egui::vec2(140.0, 44.0));
    ui.add(b).clicked()
}

fn card(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::none().fill(Color32::WHITE).stroke(Stroke::new(1.0, HAIRLINE)).rounding(18.0).inner_margin(24.0).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).size(21.0).strong());
        ui.add_space(8.0);
        body(ui);
    });
    ui.add_space(12.0);
}

impl App {
    fn new(cc: &eframe::CreationContext) -> Self {
        let mut fonts = egui::FontDefinitions::default();
        if let Ok(data) = std::fs::read(r"C:\Windows\Fonts\segoeui.ttf") {
            fonts.font_data.insert("ui".into(), egui::FontData::from_owned(data));
            fonts.families.get_mut(&egui::FontFamily::Proportional).unwrap().insert(0, "ui".into());
            cc.egui_ctx.set_fonts(fonts);
        }
        let mut v = egui::Visuals::light();
        v.override_text_color = None;
        v.selection.bg_fill = BLUE;
        v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        v.slider_trailing_fill = true;
        v.widgets.noninteractive.fg_stroke.color = INK;
        cc.egui_ctx.set_visuals(v);

        let shared = Arc::new(engine::Shared::default());
        shared.seconds.store(30, Relaxed);
        let hotkeys = GlobalHotKeyManager::new().ok();
        let key = HotKey::new(Some(Modifiers::CONTROL | Modifiers::ALT), Code::KeyS);
        if !hotkeys.as_ref().is_some_and(|m| m.register(key).is_ok()) {
            *shared.status.lock().unwrap() = "Hotkey Ctrl+Alt+S dipakai aplikasi lain".into();
        }
        let s = shared.clone();
        std::thread::spawn(move || {
            while let Ok(e) = GlobalHotKeyEvent::receiver().recv() {
                if e.state == HotKeyState::Pressed { s.clip.store(true, Relaxed); }
            }
        });
        let mics = audio::microphones();
        Self { shared, control: None, audio_stop: Default::default(), seconds: 30, per_app: false, app: None,
            apps: apps(), mic_on: false, mic: mics.first().cloned().unwrap_or_default(), mics, _hotkeys: hotkeys }
    }

    fn toggle(&mut self) {
        if let Some(stop) = self.control.take() {
            self.audio_stop.store(true, Relaxed);
            stop();
            return;
        }
        self.audio_stop = Default::default();
        self.shared.clip.store(false, Relaxed);
        self.shared.record.store(false, Relaxed);
        let mut sources = vec![];
        if !self.per_app { sources.push(Source::System) }
        else if let Some((pid, _)) = &self.app { sources.push(Source::App(*pid)) }
        if self.mic_on { sources.push(Source::Mic(self.mic.clone())) }
        *self.shared.queues.lock().unwrap() = sources.into_iter()
            .map(|s| audio::spawn(s, self.audio_stop.clone(), self.shared.status.clone())).collect();
        match engine::start(self.shared.clone()) {
            Ok(c) => {
                self.control = Some(Box::new(move || { let _ = c.stop(); }));
                *self.shared.status.lock().unwrap() = "Buffer aktif".into();
            }
            Err(e) => {
                self.audio_stop.store(true, Relaxed);
                *self.shared.status.lock().unwrap() = e.to_string();
            }
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
        let on = self.control.is_some();
        egui::TopBottomPanel::top("nav").frame(egui::Frame::none().fill(Color32::BLACK).inner_margin(12.0))
            .show(ctx, |ui| ui.label(RichText::new("Klip").color(Color32::WHITE).size(14.0)));
        egui::CentralPanel::default().frame(egui::Frame::none().fill(PARCHMENT)).show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                egui::Frame::none().fill(TILE).inner_margin(32.0).show(ui, |ui| {
                    ui.vertical_centered(|ui| {
                        ui.label(RichText::new(if on { "Siap ngeklip." } else { "Rekam momenmu." }).size(34.0).strong().color(Color32::WHITE));
                        let status = self.shared.status.lock().unwrap().clone();
                        ui.label(RichText::new(status).size(14.0).color(Color32::from_gray(204)));
                        ui.add_space(12.0);
                        if pill(ui, if on { "Matikan" } else { "Nyalakan buffer" }) { self.toggle() }
                        if on {
                            ui.add_space(8.0);
                            let rec = self.shared.record.load(Relaxed);
                            if pill(ui, if rec { "Stop & simpan" } else { "Rekam penuh" }) { self.shared.record.store(!rec, Relaxed) }
                        }
                    });
                });
                egui::Frame::none().inner_margin(20.0).show(ui, |ui| {
                    card(ui, "Klip ke belakang", |ui| {
                        ui.add(egui::Slider::new(&mut self.seconds, 5..=engine::MAX_SECONDS).suffix(" detik"));
                        self.shared.seconds.store(self.seconds, Relaxed);
                        ui.label("Hotkey: Ctrl + Alt + S");
                        ui.add_space(8.0);
                        if ui.add_enabled_ui(on, |ui| pill(ui, "Simpan klip")).inner { self.shared.clip.store(true, Relaxed) }
                    });
                    ui.add_enabled_ui(!on, |ui| {
                        card(ui, "Audio", |ui| {
                            ui.horizontal(|ui| {
                                ui.selectable_value(&mut self.per_app, false, "Semua audio Windows");
                                ui.selectable_value(&mut self.per_app, true, "Per aplikasi");
                            });
                            if self.per_app {
                                let text = self.app.as_ref().map_or("Pilih aplikasi", |a| a.1.as_str()).to_owned();
                                egui::ComboBox::from_id_salt("app").width(280.0).selected_text(text).show_ui(ui, |ui| {
                                    for a in &self.apps { ui.selectable_value(&mut self.app, Some(a.clone()), format!("{} ({})", a.1, a.0)); }
                                });
                                if ui.button("Muat ulang daftar").clicked() { self.apps = apps(); self.app = None; }
                            }
                        });
                        card(ui, "Microphone", |ui| {
                            ui.checkbox(&mut self.mic_on, "Rekam mic");
                            egui::ComboBox::from_id_salt("mic").width(280.0).selected_text(self.mic.clone()).show_ui(ui, |ui| {
                                for m in &self.mics { ui.selectable_value(&mut self.mic, m.clone(), m); }
                            });
                            if ui.button("Muat ulang device").clicked() { self.mics = audio::microphones(); }
                        });
                    });
                    ui.label("Encoder: NVIDIA (H.264, 60 fps, 20 Mbps)");
                });
            });
        });
    }
}

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([460.0, 760.0]),
        ..Default::default()
    };
    eframe::run_native("Klip", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}
