// SPDX-License-Identifier: GPL-3.0-only
//! macOS control surface. All UI, calibration drawing and registered hotkeys stay
//! on the AppKit main thread. The shared coordinator owns camera and action policy.
use crate::{app::Oculus, desktop::Highlight, voice::VoiceMode};
use eframe::egui::{self, Color32, RichText};
use global_hotkey::{
    hotkey::{Code, HotKey, Modifiers},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

const ACTIVE_INTERVAL: Duration = Duration::from_millis(34);
const IDLE_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Shortcut {
    Confirm,
    Command,
    Dictation,
    Pause,
}
const SHORTCUTS: [Shortcut; 4] = [
    Shortcut::Confirm,
    Shortcut::Command,
    Shortcut::Dictation,
    Shortcut::Pause,
];
enum Pending {
    None,
    One(Shortcut),
    Ambiguous,
    Overflow,
}

/// Register only four discrete, non-VoiceOver combinations through the OS.
/// Never install a keyboard event tap or collect other keys.
struct SessionKeys {
    manager: GlobalHotKeyManager,
    keys: [HotKey; 4],
    held: [bool; 4],
}
impl SessionKeys {
    fn new() -> Result<Self, String> {
        let manager = GlobalHotKeyManager::new().map_err(|e| e.to_string())?;
        let mods = Some(Modifiers::CONTROL | Modifiers::SHIFT);
        let keys = [
            HotKey::new(mods, Code::Space),
            HotKey::new(mods, Code::KeyR),
            HotKey::new(mods, Code::KeyD),
            HotKey::new(mods, Code::KeyP),
        ];
        // Discard events queued before this session. A large backlog is not actionable.
        let receiver = GlobalHotKeyEvent::receiver();
        for _ in receiver.try_iter().take(64) {}
        if !receiver.is_empty() {
            return Err("A previous shortcut queue has not drained.".into());
        }
        for (i, key) in keys.iter().copied().enumerate() {
            if let Err(err) = manager.register(key) {
                let _ = manager.unregister_all(&keys[..i]);
                return Err(format!(
                    "Registration failed: {err}. Check for conflicting shortcuts."
                ));
            }
        }
        Ok(Self {
            manager,
            keys,
            held: [false; 4],
        })
    }
    fn poll(&mut self) -> Pending {
        let recv = GlobalHotKeyEvent::receiver();
        let mut first = None;
        let mut ambiguous = false;
        // Prevent OS repeat from turning one press into several actions.
        for event in recv.try_iter().take(64) {
            let Some(i) = self.keys.iter().position(|k| k.id() == event.id()) else {
                continue;
            };
            if event.state() == HotKeyState::Released {
                self.held[i] = false;
            } else if !self.held[i] {
                self.held[i] = true;
                let shortcut = SHORTCUTS[i];
                if shortcut == Shortcut::Pause {
                    // Emergency pause dominates even if other actions were queued.
                    first = Some(Shortcut::Pause);
                } else if first.is_none() {
                    first = Some(shortcut);
                } else {
                    ambiguous = true;
                }
            }
        }
        if !recv.is_empty() {
            return Pending::Overflow;
        }
        if first == Some(Shortcut::Pause) {
            return Pending::One(Shortcut::Pause);
        }
        if ambiguous {
            return Pending::Ambiguous;
        }
        first.map(Pending::One).unwrap_or(Pending::None)
    }
}
impl Drop for SessionKeys {
    fn drop(&mut self) {
        let _ = self.manager.unregister_all(&self.keys);
    }
}

struct MacWindow {
    control: Oculus,
    calibration: Highlight,
    model_text: String,
    camera_index: u32,
    shortcuts_enabled: bool,
    shortcuts_attempted: bool,
    shortcuts_error: Option<String>,
    shortcuts: Option<SessionKeys>,
    zoom: f32,
    voice_session_armed: bool,
    floating: bool,
    last_update: Instant,
    observed_pause: u64,
}
impl MacWindow {
    fn new(ctx: &egui::Context) -> Self {
        let control = Oculus::new();
        let observed_pause = control.pause_generation();
        let mut style = (*ctx.style()).clone();
        style.spacing.interact_size.y = 34.0;
        style.spacing.item_spacing = egui::vec2(10.0, 8.0);
        for role in [egui::TextStyle::Body, egui::TextStyle::Button] {
            style
                .text_styles
                .insert(role, egui::FontId::proportional(16.0));
        }
        ctx.set_style(style);
        Self {
            model_text: control.model_path.to_string_lossy().into_owned(),
            camera_index: control.camera_index,
            control,
            calibration: Highlight::new(),
            shortcuts_enabled: true,
            shortcuts_attempted: false,
            shortcuts_error: None,
            shortcuts: None,
            zoom: 1.0,
            voice_session_armed: false,
            floating: true,
            last_update: Instant::now(),
            observed_pause,
        }
    }

    fn session_active(&self) -> bool {
        self.control.running() || self.voice_session_armed || self.control.voice_mode().is_some()
    }
    fn sync_shortcuts(&mut self) {
        let generation = self.control.pause_generation();
        if self.observed_pause != generation {
            self.observed_pause = generation;
            self.voice_session_armed = false;
            self.shortcuts = None;
            self.shortcuts_attempted = false;
        }
        if !self.control.voice_enabled || !self.shortcuts_enabled {
            self.voice_session_armed = false;
        }
        let need = self.shortcuts_enabled && self.session_active();
        if !need {
            self.shortcuts = None;
            self.shortcuts_attempted = false;
            self.shortcuts_error = None;
        } else if !self.shortcuts_attempted {
            self.shortcuts_attempted = true;
            match SessionKeys::new() {
                Ok(keys) => self.shortcuts = Some(keys),
                Err(err) => self.shortcuts_error = Some(err),
            }
        }
    }
    fn pause(&mut self) {
        self.shortcuts = None;
        self.voice_session_armed = false;
        self.control.pause();
        let _ = self.calibration.show(None);
    }
    fn start(&mut self) {
        // Preserve the original PathBuf if no edit was made, including non-UTF-8 paths.
        let path = if self.model_text.as_str() == self.control.model_path.to_string_lossy().as_ref()
        {
            self.control.model_path.clone()
        } else {
            PathBuf::from(self.model_text.trim())
        };
        self.control.start(self.camera_index, path);
    }
    fn sync_marker(&mut self) {
        let result = match self.control.marker() {
            Some(point) => self.calibration.calibration_marker(point),
            None => self.calibration.show(None),
        };
        if let Err(error) = result {
            // Without a visible target there must never be a calibration confirmation.
            self.pause();
            self.control.notice =
                format!("Calibration marker unavailable. Session paused: {error}");
        }
    }

    fn handle_shortcut(&mut self, shortcut: Shortcut) {
        match shortcut {
            Shortcut::Pause => self.pause(),
            Shortcut::Confirm => self.control.confirm(),
            Shortcut::Command => self.control.toggle_voice(VoiceMode::Command),
            Shortcut::Dictation => self.control.toggle_voice(VoiceMode::Dictation),
        }
    }

    fn session(&mut self, ui: &mut egui::Ui) {
        ui.heading("Session");
        let running = self.control.running();
        ui.label(RichText::new(self.control.status()).strong());
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !running && self.control.gaze_enabled,
                    egui::Button::new("Start camera").min_size(egui::vec2(124., 40.)),
                )
                .clicked()
            {
                self.start();
            }
            if ui.button("Pause all").clicked() {
                self.pause();
            }
            if ui
                .add_enabled(running, egui::Button::new("Confirm / select"))
                .clicked()
            {
                self.control.confirm();
            }
        });
        ui.label("Camera and desktop control stop on Pause. Use Pause then Start to recalibrate.");
        if self.control.marker().is_some() {
            ui.separator();
            ui.label(RichText::new("Calibration in progress").strong().size(18.));
            ui.label("Look steadily at the cross on the primary display and confirm each new point. Nine fitting points, then three check points. The cross is not your current gaze.");
            ui.label("Confirm with the global shortcut, a mapped switch or a requested voice command. Looking alone cannot confirm calibration.");
        } else if running {
            ui.label(
                RichText::new(format!("Current target: {}", self.control.target_label())).strong(),
            );
            let progress = self.control.dwell_progress();
            if self.control.dwell && progress > 0.0 {
                ui.add(egui::ProgressBar::new(progress.clamp(0.0, 1.0)).text("Dwell selection"));
                ui.label("Look away or Pause before the bar fills to cancel.");
            }
        }
        ui.separator();
        ui.label(&self.control.notice);
    }

    fn voice(&mut self, ui: &mut egui::Ui) {
        ui.heading("Voice");
        ui.label("Hex records only after you request it. Use the same command or dictation control to finish. Use global shortcuts without bringing this window to the front.");
        if ui
            .add_enabled(
                self.control.voice_enabled && self.shortcuts_enabled,
                egui::Checkbox::new(
                    &mut self.voice_session_armed,
                    "Arm voice-only shortcuts (camera not needed)",
                ),
            )
            .changed()
        {
            if !self.voice_session_armed && !self.control.running() {
                self.control.cancel();
            }
            self.sync_shortcuts();
        }
        ui.label("Arming registers the shortcuts, not the microphone. Use the shortcuts while the intended app has focus.");
        ui.horizontal_wrapped(|ui| {
            let voice = self.control.voice_mode();
            let command = if voice == Some(VoiceMode::Command) {
                "Finish command"
            } else {
                "Start command"
            };
            let dictation = if voice == Some(VoiceMode::Dictation) {
                "Finish dictation"
            } else {
                "Start dictation"
            };
            if ui
                .add_enabled(
                    self.control.voice_enabled && voice != Some(VoiceMode::Dictation),
                    egui::Button::new(command),
                )
                .clicked()
            {
                self.control.toggle_voice(VoiceMode::Command);
            }
            if ui
                .add_enabled(
                    self.control.voice_enabled && voice != Some(VoiceMode::Command),
                    egui::Button::new(dictation),
                )
                .clicked()
            {
                self.control.toggle_voice(VoiceMode::Dictation);
            }
            if ui.button("Cancel action / voice").clicked() {
                self.control.cancel();
            }
        });
        ui.label("Command examples: select, focus, scroll down, cancel, pause. Dictation requires an eligible editable target; arbitrary spoken commands are not run.");
    }

    fn settings(&mut self, ui: &mut egui::Ui) {
        ui.heading("Settings");
        let mut gaze = self.control.gaze_enabled;
        if ui.checkbox(&mut gaze, "Gaze available").changed() {
            self.control.set_gaze_enabled(gaze);
        }
        let mut voice = self.control.voice_enabled;
        if ui.checkbox(&mut voice, "Voice available").changed() {
            self.control.set_voice_enabled(voice);
        }
        let mut remember = self.control.remember_camera;
        if ui
            .add_enabled(
                self.control.running() || remember,
                egui::Checkbox::new(&mut remember, "Open camera on future launches"),
            )
            .changed()
        {
            self.control.set_remember_camera(remember);
        }
        ui.label(
            "Off initially. Start authorizes this session. Pause forgets automatic camera start.",
        );
        ui.add_enabled_ui(!self.control.running(), |ui| {
            ui.horizontal(|ui| {
                let label = ui.label("Camera index:");
                ui.add(egui::DragValue::new(&mut self.camera_index).range(0..=63))
                    .labelled_by(label.id);
            });
            let label = ui.label("Local Face Landmarker .task file:");
            ui.add(
                egui::TextEdit::singleline(&mut self.model_text)
                    .desired_width(f32::INFINITY)
                    .hint_text("/your/local/face_landmarker.task"),
            )
            .labelled_by(label.id);
        });
        let mut dwell = self.control.dwell;
        if ui
            .add_enabled(
                self.control.running(),
                egui::Checkbox::new(&mut dwell, "Select with steady gaze (1.8 second dwell)"),
            )
            .changed()
        {
            self.control.set_dwell(dwell);
        }
        ui.label("Optional per session, off initially. Does not confirm uncalibrated points. Only fresh, eligible controls can activate.");
        if ui
            .checkbox(
                &mut self.shortcuts_enabled,
                "Global confirmation and pause shortcuts",
            )
            .changed()
        {
            self.sync_shortcuts();
        }
        match &self.shortcuts_error {
            Some(err) => {
                ui.colored_label(
                    Color32::from_rgb(224, 153, 73),
                    format!("Shortcuts unavailable: {err}"),
                );
                ui.label("Toggle this setting to retry. Use an independent input method until registration succeeds.");
            }
            None if self.shortcuts.is_some() => {
                ui.label("Global shortcuts registered.");
            }
            None => {
                ui.label("Global shortcuts idle. Registration starts with an active camera or voice session.");
            }
        };
        egui::Grid::new("shortcut-help")
            .num_columns(2)
            .striped(true)
            .show(ui, |ui| {
                for (key, action) in [
                    ("Ctrl + Shift + Space", "Confirm / select"),
                    ("Ctrl + Shift + R", "Start / finish command"),
                    ("Ctrl + Shift + D", "Start / finish dictation"),
                    ("Ctrl + Shift + P", "Pause immediately"),
                ] {
                    ui.label(key);
                    ui.label(action);
                    ui.end_row();
                }
            });
        if ui
            .checkbox(
                &mut self.floating,
                "Keep control panel visible above other windows",
            )
            .changed()
        {
            let level = if self.floating {
                egui::WindowLevel::AlwaysOnTop
            } else {
                egui::WindowLevel::Normal
            };
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::WindowLevel(level));
        }
        ui.label("Keep the Oculus panel visible during control. Minimizing or hiding can interrupt the session.");
        ui.horizontal(|ui| {
            ui.label("Text and control size:");
            for factor in [1.0, 1.25, 1.5] {
                let label = format!("{}%", (factor * 100.0) as u32);
                if ui
                    .selectable_label((self.zoom - factor).abs() < 0.001, label)
                    .clicked()
                {
                    self.zoom = factor;
                    ui.ctx().set_zoom_factor(factor);
                }
            }
        });
    }
}

impl eframe::App for MacWindow {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let now = Instant::now();
        let gap = now.saturating_duration_since(self.last_update);
        self.last_update = now;
        self.sync_shortcuts();
        let pending = self
            .shortcuts
            .as_mut()
            .map_or(Pending::None, SessionKeys::poll);
        let active = self.session_active();
        let minimized = ctx.input(|i| i.viewport().minimized == Some(true));
        if ctx.input(|i| i.viewport().close_requested()) {
            self.shortcuts = None;
            self.control.cancel();
            let _ = self.calibration.show(None);
            return;
        }
        if active && (gap > Duration::from_secs(1) || minimized) {
            self.pause();
            self.control.notice =
                "Control paused after the window stopped updating. Start again when it is visible."
                    .into();
        } else if gap > Duration::from_millis(250) && self.control.dwell {
            self.control.set_dwell(false);
        }
        let mut shortcut = None;
        match pending {
            Pending::Overflow | Pending::One(Shortcut::Pause) => self.pause(),
            Pending::Ambiguous => {
                self.control.notice = "Simultaneous shortcuts ignored. Try again.".into()
            }
            Pending::One(action) => {
                if gap <= Duration::from_millis(250) && !minimized {
                    shortcut = Some(action);
                } else if self.control.running()
                    || self.control.voice_busy()
                    || self.voice_session_armed
                {
                    self.control.notice = "Stale shortcut ignored. Press again.".into();
                }
            }
            Pending::None => {}
        }
        self.control.tick();
        self.sync_shortcuts();
        self.sync_marker();
        // Tick refreshes eligibility before the deliberate confirmation. If a marker
        // failed, pause already stopped the session so its confirmation cannot act.
        if let Some(action) = shortcut {
            if self.session_active() {
                self.handle_shortcut(action);
            }
        }
        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading("Oculus");
                ui.label("Local gaze + speech control");
                ui.menu_button("Session", |ui| {
                    if ui.button("Pause all").clicked() {
                        self.pause();
                        ui.close_menu();
                    }
                    if ui.button("Quit").clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        ui.close_menu();
                    }
                });
            });
        });
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                self.session(ui);
                ui.separator();
                self.voice(ui);
                ui.separator();
                self.settings(ui);
                ui.separator();
                ui.heading("Permissions & privacy");
                ui.label("Start camera grants Oculus permission to request camera access. macOS may ask separately. Approve Camera and Accessibility only for your actual launching app in System Settings → Privacy & Security. Hex handles its own microphone permission.");
                ui.label("No camera frames or transcripts are kept by Oculus. Keep a keyboard, mouse or independently available switch within reach during the prototype trials.");
            });
        });
        self.sync_shortcuts();
        // A UI action may advance calibration or stop the camera this same frame.
        self.sync_marker();
        ctx.request_repaint_after(
            if self.control.running() || self.voice_session_armed || self.control.voice_busy() {
                ACTIVE_INTERVAL
            } else {
                IDLE_INTERVAL
            },
        );
    }
}
impl Drop for MacWindow {
    fn drop(&mut self) {
        self.shortcuts = None;
        let _ = self.calibration.show(None);
        // Oculus::Drop shuts down the session yet retains an explicit future-start choice.
    }
}

pub fn run() -> Result<(), String> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Oculus")
            .with_app_id("dev.oculusassist.desktop")
            .with_inner_size([560., 680.])
            .with_min_inner_size([400., 380.])
            .with_always_on_top(),
        renderer: eframe::Renderer::Glow,
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "Oculus",
        options,
        Box::new(|cc| Ok(Box::new(MacWindow::new(&cc.egui_ctx)))),
    )
    .map_err(|e| format!("Oculus window failed: {e}"))
}

pub fn fatal(message: &str) {
    eprintln!("{message}");
}
