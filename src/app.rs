// SPDX-License-Identifier: GPL-3.0-only
//! Shared, local session coordinator. UI thread owns intent; native target queries and
//! actions run on one bounded worker. No input, transcription or target labels go to disk.
use crate::{
    desktop::{self, Highlight, Target},
    gaze::GazeTracker,
    intent::{self, Intent},
    vision::VisionStream,
    voice::{HexVoice, VoiceEvent, VoiceMode},
};
use std::{
    env, fs,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
const FRESH: Duration = Duration::from_millis(250);
const LOOKUP_INTERVAL: Duration = Duration::from_millis(80);
const DWELL: Duration = Duration::from_millis(1800);

fn settings_path() -> Option<PathBuf> {
    #[cfg(windows)]
    let dir = env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    #[cfg(target_os = "macos")]
    let dir = PathBuf::from(env::var_os("HOME")?).join("Library/Application Support");
    Some(dir.join("OculusAssist").join("settings-v1.json"))
}
fn prefs() -> serde_json::Value {
    settings_path()
        .and_then(|p| {
            fs::metadata(&p)
                .ok()
                .filter(|m| m.len() < 16384)
                .and_then(|_| fs::read(p).ok())
        })
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}
fn same(a: &Target, b: &Target) -> bool {
    a.same_identity(b) && a.rect == b.rect
}
fn inside(p: [f64; 2], r: [f64; 4]) -> bool {
    p[0] >= r[0] && p[0] < r[2] && p[1] >= r[1] && p[1] < r[3]
}

enum Action {
    Select,
    Focus,
    Scroll(i32),
    Type(String),
}
enum Job {
    Look(u64, Instant, [f64; 2]),
    SwitchFocus(u64, Instant),
    Focus(u64, Instant, Option<VoiceMode>),
    Act(u64, Instant, Option<[f64; 2]>, Target, Action),
}
enum Reply {
    Found(u64, Instant, Result<Option<Target>, String>),
    Focus(
        u64,
        Instant,
        Option<VoiceMode>,
        Result<Option<Target>, String>,
    ),
    Done(u64, Result<(), String>),
}
struct Desktop {
    send: SyncSender<Job>,
    recv: Receiver<Reply>,
    epoch: Arc<AtomicU64>,
}
impl Desktop {
    fn new() -> Self {
        let (send, jobs) = mpsc::sync_channel::<Job>(2);
        let (out, recv) = mpsc::channel();
        let epoch = Arc::new(AtomicU64::new(1));
        let gate = epoch.clone();
        let _ = thread::Builder::new()
            .name("oculus-accessibility".into())
            .spawn(move || {
                while let Ok(job) = jobs.recv() {
                    let current =
                        |n, t: Instant| gate.load(Ordering::Acquire) == n && t.elapsed() <= FRESH;
                    let reply = match job {
                        Job::SwitchFocus(n, t) => Reply::Done(
                            n,
                            (|| {
                                if !current(n, t) {
                                    return Err("Switch press expired.".into());
                                }
                                let bound = desktop::focused_target()?
                                    .ok_or("No eligible focused control.")?;
                                if !current(n, t) {
                                    return Err("Switch press expired.".into());
                                }
                                let fresh = desktop::focused_target()?
                                    .ok_or("Focused control disappeared.")?;
                                if !same(&bound, &fresh) {
                                    return Err("Focus changed. No action.".into());
                                }
                                desktop::activate_guarded(&fresh, &|| current(n, t))
                            })(),
                        ),
                        Job::Look(n, t, p) => Reply::Found(
                            n,
                            t,
                            if current(n, t) {
                                desktop::target_at(p[0], p[1])
                            } else {
                                Ok(None)
                            },
                        ),
                        Job::Focus(n, t, mode) => Reply::Focus(
                            n,
                            t,
                            mode,
                            if current(n, t) {
                                desktop::focused_target()
                            } else {
                                Ok(None)
                            },
                        ),
                        Job::Act(n, t, p, bound, action) => Reply::Done(
                            n,
                            (|| {
                                if !current(n, t) {
                                    return Err("Input expired.".into());
                                }
                                let fresh = match p {
                                    Some(q) => desktop::target_at(q[0], q[1])?,
                                    None => desktop::focused_target()?,
                                }
                                .ok_or("Target is no longer available.")?;
                                if !same(&bound, &fresh) || !current(n, t) {
                                    return Err("Target changed; nothing was sent.".into());
                                }
                                match action {
                                    Action::Select => {
                                        desktop::activate_guarded(&fresh, &|| current(n, t))
                                    }
                                    Action::Focus => {
                                        desktop::focus_target_guarded(&fresh, &|| current(n, t))
                                    }
                                    Action::Scroll(d) => {
                                        desktop::scroll_guarded(&fresh, d, &|| current(n, t))
                                    }
                                    Action::Type(s) => {
                                        desktop::type_text_guarded(&fresh, &s, &|| current(n, t))
                                    }
                                }
                            })(),
                        ),
                    };
                    if out.send(reply).is_err() {
                        break;
                    }
                }
            });
        Self { send, recv, epoch }
    }
    fn id(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }
    fn revoke(&self) {
        self.epoch.fetch_add(1, Ordering::AcqRel);
    }
}
enum Anchor {
    Target(Target),
    Focused(Target),
    Calibration([f64; 2]),
    None,
}
pub struct Oculus {
    pub camera_index: u32,
    pub model_path: PathBuf,
    pub gaze_enabled: bool,
    pub voice_enabled: bool,
    pub dwell: bool,
    pub notice: String,
    pause_generation: u64,
    pub remember_camera: bool,
    vision: Option<VisionStream>,
    voice: HexVoice,
    capture: Option<(VoiceMode, Anchor)>,
    tracker: GazeTracker,
    rect: [f64; 4],
    checked_display: Instant,
    desktop: Desktop,
    highlight: Highlight,
    live: Option<([f64; 2], Instant)>,
    last_frame: Option<Instant>,
    current: Option<(Target, Instant)>,
    lookup_pending: bool,
    focus_pending: bool,
    focus_seen: Option<Instant>,
    action_pending: bool,
    last_lookup: Option<Instant>,
    anchor_since: Instant,
    fired: Option<Target>,
    marker_since: Instant,
    last_marker: Option<[f64; 2]>,
}
impl Oculus {
    pub fn new() -> Self {
        let p = prefs();
        let now = Instant::now();
        let rect = desktop::screen_rect().unwrap_or([0.0; 4]);
        let mut a = Self {
            camera_index: p["camera"]
                .as_u64()
                .and_then(|i| u32::try_from(i).ok())
                .unwrap_or(0),
            model_path: p["model"]
                .as_str()
                .map(PathBuf::from)
                .or_else(|| env::var_os("OCULUS_MODEL").map(PathBuf::from))
                .unwrap_or_default(),
            gaze_enabled: p["gaze"].as_bool().unwrap_or(true),
            voice_enabled: p["voice"].as_bool().unwrap_or(true),
            // Automatic activation always starts off; opt in again per session.
            dwell: false,
            notice: "Choose a local model, then Start camera. Voice listens only when requested."
                .into(),
            pause_generation: 0,
            remember_camera: p["rememberCamera"].as_bool() == Some(true),
            vision: None,
            voice: HexVoice::new(),
            capture: None,
            tracker: GazeTracker::new(rect[2] - rect[0], rect[3] - rect[1]),
            rect,
            checked_display: now,
            desktop: Desktop::new(),
            highlight: Highlight::new(),
            focus_pending: false,
            focus_seen: None,
            live: None,
            last_frame: None,
            current: None,
            lookup_pending: false,
            action_pending: false,
            last_lookup: None,
            anchor_since: now,
            fired: None,
            marker_since: now,
            last_marker: None,
        };
        if a.gaze_enabled && a.remember_camera {
            a.start(a.camera_index, a.model_path.clone());
        }
        a
    }
    fn persist(&mut self) {
        let result = (|| -> Option<()> {
            let p = settings_path()?;
            fs::create_dir_all(p.parent()?).ok()?;
            let tmp = p.with_extension(format!("{}.tmp", std::process::id()));
            let v = serde_json::json!({"gaze":self.gaze_enabled,"voice":self.voice_enabled,"camera":self.camera_index,
                "model":self.model_path.to_str()?,"rememberCamera":self.remember_camera});
            fs::write(&tmp, serde_json::to_vec(&v).ok()?).ok()?;
            if fs::rename(&tmp, &p).is_err() {
                let _ = fs::remove_file(&tmp);
                return None;
            }
            Some(())
        })();
        if result.is_none() {
            self.notice.push_str(" Settings could not be saved.");
        }
    }
    pub fn start(&mut self, index: u32, path: PathBuf) {
        if !self.gaze_enabled {
            self.notice = "Enable gaze in Settings first.".into();
            return;
        }
        if self.running() {
            self.notice = "Pause the camera before changing devices.".into();
            return;
        }
        let rect = match desktop::screen_rect() {
            Ok(r) if r[2] > r[0] && r[3] > r[1] => r,
            _ => {
                self.notice = "Primary display unavailable.".into();
                return;
            }
        };
        if path.as_os_str().is_empty() {
            self.notice = "Choose a local face-landmarker .task file first.".into();
            return;
        }
        match VisionStream::start(index, path.clone()) {
            Ok(stream) => {
                self.rect = rect;
                self.tracker = GazeTracker::new(rect[2] - rect[0], rect[3] - rect[1]);
                self.vision = Some(stream);
                self.camera_index = index;
                self.model_path = path;
                self.last_frame = None;
                self.notice = "Camera requested. Look at each marker and confirm.".into();
                self.persist();
            }
            Err(e) => {
                self.notice = e;
                self.remember_camera = false;
                self.persist();
            }
        }
    }
    pub fn voice_busy(&self) -> bool {
        self.voice.is_busy() || self.focus_pending
    }
    pub fn voice_mode(&self) -> Option<VoiceMode> {
        self.capture.as_ref().map(|(m, _)| *m)
    }
    pub fn cancel(&mut self) {
        self.desktop.revoke();
        self.capture = None;
        self.voice.cancel();
        self.anchor_since = Instant::now();
        self.focus_seen = None;
        self.dwell = false;
        self.notice = "Cancelled. Dwell off.".into()
    }
    pub fn dwell_progress(&self) -> f32 {
        if !self.dwell || self.voice.is_busy() {
            return 0.0;
        }
        let age = if self.eligible().is_some() && self.fired.is_none() {
            self.anchor_since.elapsed()
        } else {
            return 0.0;
        };
        (age.as_secs_f32() / DWELL.as_secs_f32()).clamp(0.0, 1.0)
    }
    pub fn set_remember_camera(&mut self, on: bool) {
        if on && !self.running() {
            self.notice = "Start the camera once before enabling automatic startup.".into();
            return;
        }
        self.remember_camera = on;
        self.notice = if on {
            "Camera may open on launch after you select a model and finish setup."
        } else {
            "Camera will not open on launch."
        }
        .into();
        self.persist()
    }
    pub fn running(&self) -> bool {
        self.vision.is_some()
    }
    pub fn set_gaze_enabled(&mut self, on: bool) {
        if self.gaze_enabled == on {
            return;
        }
        self.gaze_enabled = on;
        if !on {
            self.pause()
        } else {
            self.notice = "Gaze enabled. Start the camera when ready.".into();
            self.persist()
        }
    }
    pub fn set_voice_enabled(&mut self, on: bool) {
        if self.voice_enabled == on {
            return;
        }
        self.voice_enabled = on;
        if !on {
            self.voice.cancel();
            self.capture = None;
            self.desktop.revoke()
        }
        self.notice = if on {
            "Voice available; not listening."
        } else {
            "Voice disabled."
        }
        .into();
        self.persist()
    }
    pub fn set_dwell(&mut self, on: bool) {
        self.dwell = on;
        self.anchor_since = Instant::now();
        self.marker_since = Instant::now();
        self.notice = if on {
            "Dwell on after calibration. Hold on a target for 1.8 seconds to select."
        } else {
            "Dwell off."
        }
        .into()
    }
    fn clear_target(&mut self) {
        if self.current.is_some() || self.live.is_some() || self.lookup_pending {
            self.desktop.revoke()
        }
        self.live = None;
        self.current = None;
        self.last_lookup = None;
        if matches!(self.capture, Some((_, Anchor::Target(_)))) {
            self.voice.cancel();
            self.capture = None;
            self.anchor_since = Instant::now();
        }
        let _ = self.highlight.show(None);
    }
    pub fn pause_generation(&self) -> u64 {
        self.pause_generation
    }
    pub fn pause(&mut self) {
        self.pause_generation = self.pause_generation.wrapping_add(1);
        self.desktop.revoke();
        self.clear_target();
        self.fired = None;
        self.voice.cancel();
        self.capture = None;
        if let Some(mut s) = self.vision.take() {
            s.stop()
        }
        self.tracker.reset();
        self.last_frame = None;
        self.last_marker = None;
        self.dwell = false;
        self.remember_camera = false;
        self.notice = "Paused. Camera off; no desktop actions.".into();
        self.persist()
    }
    pub fn marker(&self) -> Option<[f64; 2]> {
        self.vision.as_ref()?;
        let p = self.tracker.calibration_target()?;
        Some([self.rect[0] + p[0], self.rect[1] + p[1]])
    }
    pub fn target_label(&self) -> String {
        self.current
            .as_ref()
            .map(|(t, _)| t.label.chars().take(80).collect())
            .unwrap_or_else(|| "No eligible target".into())
    }
    pub fn status(&self) -> String {
        match &self.vision {
            None => {
                if self.voice.is_busy() {
                    "Camera off | voice active".into()
                } else {
                    "Camera off | voice idle".into()
                }
            }
            Some(v) => format!(
                "{}  |  {}  |  Voice {}",
                v.status(),
                self.tracker.status(),
                if self.voice.is_busy() {
                    "active"
                } else {
                    "idle"
                }
            ),
        }
    }
    fn eligible(&self) -> Option<Target> {
        let (p, t) = self.live?;
        let (target, found) = self.current.as_ref()?;
        (t.elapsed() <= FRESH && found.elapsed() <= FRESH && inside(p, target.rect))
            .then(|| target.clone())
    }
    fn send_action(&mut self, target: Target, action: Action) {
        if self.action_pending || self.eligible().is_none_or(|t| !same(&t, &target)) {
            self.notice = "No fresh matching target.".into();
            return;
        }
        let Some((p, t)) = self.live else { return };
        if self
            .desktop
            .send
            .try_send(Job::Act(self.desktop.id(), t, Some(p), target, action))
            .is_ok()
        {
            self.action_pending = true
        } else {
            self.notice = "Desktop busy. Try again.".into()
        }
    }
    fn dispatch_anchored(&mut self, a: Anchor, action: Action) {
        match a {
            Anchor::Target(t) => self.send_action(t, action),
            Anchor::Focused(t) => {
                let now = Instant::now();
                if self.action_pending || self.focus_seen.is_none_or(|s| s.elapsed() > FRESH) {
                    self.notice = "Focused target expired. Nothing was sent.".into();
                    return;
                }
                if self
                    .desktop
                    .send
                    .try_send(Job::Act(self.desktop.id(), now, None, t, action))
                    .is_ok()
                {
                    self.action_pending = true
                } else {
                    self.notice = "Desktop busy. Try again.".into()
                }
            }
            _ => self.notice = "No external target was bound at speech onset.".into(),
        }
    }
    fn begin_capture(&mut self, mode: VoiceMode, anchor: Anchor) {
        self.anchor_since = Instant::now();
        if let Some(t) = self.eligible() {
            self.fired = Some(t)
        }
        if mode == VoiceMode::Dictation && !matches!(anchor, Anchor::Target(_) | Anchor::Focused(_))
        {
            self.notice = "Focus an ordinary editable control before dictating.".into();
            return;
        }
        match self.voice.start(mode) {
            Ok(()) => {
                self.capture = Some((mode, anchor));
                self.notice = "Starting Hex; wait for its recording indicator.".into()
            }
            Err(e) => self.notice = e,
        }
    }
    pub fn confirm(&mut self) {
        if self.marker().is_some() {
            if self.tracker.confirm_calibration() {
                self.notice = "Point accepted.".into()
            } else {
                self.notice = "Hold your gaze on the marker; it needs fresh, stable samples.".into()
            }
            self.marker_since = Instant::now();
            return;
        }
        if let Some(t) = self.eligible() {
            self.fired = Some(t.clone());
            self.send_action(t, Action::Select)
        } else if !self.running() && !self.action_pending && !self.voice_busy() {
            if self
                .desktop
                .send
                .try_send(Job::SwitchFocus(self.desktop.id(), Instant::now()))
                .is_ok()
            {
                self.action_pending = true
            } else {
                self.notice = "Desktop busy. Try again.".into()
            }
        } else {
            self.notice = "No fresh eligible target.".into()
        }
    }
    pub fn toggle_voice(&mut self, mode: VoiceMode) {
        if !self.voice_enabled {
            self.notice = "Voice is disabled.".into();
            return;
        }
        if self.voice.is_busy() {
            if self.capture.as_ref().is_some_and(|(m, _)| *m == mode) {
                self.notice = self
                    .voice
                    .stop()
                    .err()
                    .unwrap_or_else(|| "Waiting for the transcript.".into())
            } else {
                self.notice = "Finish the active voice mode first.".into()
            }
            return;
        }
        if self.focus_pending || self.action_pending {
            self.notice = "Checking the foreground target; wait a moment.".into();
            return;
        }
        if let Some(t) = self.eligible() {
            self.begin_capture(mode, Anchor::Target(t))
        } else if let Some(p) = self.marker() {
            self.begin_capture(mode, Anchor::Calibration(p))
        } else if !self.running() || !self.gaze_enabled {
            if self
                .desktop
                .send
                .try_send(Job::Focus(self.desktop.id(), Instant::now(), Some(mode)))
                .is_ok()
            {
                self.focus_pending = true;
                self.notice = "Checking the focused control before listening.".into()
            } else {
                self.notice = "Desktop busy. Try again.".into()
            }
        } else {
            self.begin_capture(mode, Anchor::None)
        }
    }
    fn transcript(&mut self, mode: VoiceMode, text: String) {
        self.anchor_since = Instant::now();
        if let Some(t) = self.eligible() {
            self.fired = Some(t)
        }
        let Some((m, a)) = self.capture.take() else {
            return;
        };
        if m != mode || !self.voice_enabled {
            return;
        }
        if mode == VoiceMode::Command {
            let Some(i) = intent::parse_command(&text) else {
                self.notice = "Unrecognized command. No action.".into();
                return;
            };
            match i {
                Intent::Cancel => {
                    self.cancel();
                    return;
                }
                Intent::Pause => {
                    self.pause();
                    return;
                }
                Intent::Select if matches!(a,Anchor::Calibration(p) if self.marker()==Some(p)) => {
                    self.confirm();
                    return;
                }
                _ => {}
            }
            match i {
                Intent::Select => self.dispatch_anchored(a, Action::Select),
                Intent::Focus => self.dispatch_anchored(a, Action::Focus),
                Intent::Scroll(d) => self.dispatch_anchored(a, Action::Scroll(d)),
                _ => {}
            }
        } else {
            self.dispatch_anchored(a, Action::Type(text))
        }
    }
    pub fn tick(&mut self) {
        let now = Instant::now();
        if self.running() && self.checked_display.elapsed() >= Duration::from_millis(500) {
            self.checked_display = now;
            if desktop::screen_rect().ok() != Some(self.rect) {
                self.pause();
                self.notice = "Display changed. Start again to recalibrate.".into();
                return;
            }
        }
        if let Some(f) = self.vision.as_ref().and_then(|s| s.take_latest()) {
            self.last_frame = Some(f.timestamp);
            match self.tracker.process(&f.landmarks, f.timestamp) {
                Some(s)
                    if !s.calibrating
                        && self.tracker.is_calibrated()
                        && s.confidence >= 0.45
                        && f.timestamp.elapsed() <= FRESH =>
                {
                    let p = [s.x + self.rect[0], s.y + self.rect[1]];
                    if self
                        .current
                        .as_ref()
                        .is_some_and(|(t, _)| !inside(p, t.rect))
                    {
                        self.clear_target()
                    }
                    self.live = Some((p, f.timestamp));
                }
                _ => {
                    self.clear_target();
                    if f.landmarks.is_empty()
                        && matches!(self.capture, Some((_, Anchor::Calibration(_))))
                    {
                        self.capture = None;
                        self.voice.cancel();
                    }
                }
            }
        } else if self.last_frame.is_some_and(|t| t.elapsed() > FRESH) {
            self.last_frame = None;
            self.tracker.process(&[], now);
            self.clear_target();
            if matches!(self.capture, Some((_, Anchor::Calibration(_)))) {
                self.capture = None;
                self.voice.cancel();
            }
        }
        if self
            .current
            .as_ref()
            .is_some_and(|(_, t)| t.elapsed() > FRESH)
        {
            self.clear_target();
        }
        while let Ok(r) = self.desktop.recv.try_recv() {
            match r {
                Reply::Focus(n, t, mode, res) => {
                    self.focus_pending = false;
                    if n != self.desktop.id() || !self.voice_enabled {
                        continue;
                    }
                    if t.elapsed() > FRESH {
                        self.capture = None;
                        self.voice.cancel();
                        self.notice = "Foreground check expired.".into();
                        continue;
                    }
                    let target = match res {
                        Ok(v) => v,
                        Err(e) => {
                            self.notice = e;
                            self.capture = None;
                            self.voice.cancel();
                            continue;
                        }
                    };
                    if let Some(mode) = mode {
                        self.focus_seen = Some(t);
                        self.begin_capture(
                            mode,
                            target.map(Anchor::Focused).unwrap_or(Anchor::None),
                        )
                    } else if let Some((_, Anchor::Focused(old))) = &self.capture {
                        if target.as_ref().is_some_and(|new| same(old, new)) {
                            self.focus_seen = Some(t)
                        } else {
                            self.desktop.revoke();
                            self.voice.cancel();
                            self.capture = None;
                            self.focus_seen = None;
                            self.notice = "Focus changed. Nothing was sent.".into()
                        }
                    }
                }
                Reply::Done(n, res) => {
                    self.action_pending = false;
                    if n == self.desktop.id() {
                        self.notice = res.err().unwrap_or_else(|| "Action completed.".into())
                    }
                }
                Reply::Found(n, t, r) => {
                    self.lookup_pending = false;
                    if n != self.desktop.id() || t.elapsed() > FRESH {
                        continue;
                    }
                    let Some((pt, seen)) = self.live else {
                        continue;
                    };
                    if seen.elapsed() > FRESH {
                        continue;
                    }
                    match r {
                        Ok(Some(next)) if inside(pt, next.rect) => {
                            if self
                                .current
                                .as_ref()
                                .is_none_or(|(old, _)| !same(old, &next))
                            {
                                self.desktop.revoke();
                                self.anchor_since = now;
                                if matches!(self.capture,Some((_,Anchor::Target(ref held))) if !same(held,&next))
                                {
                                    self.voice.cancel();
                                    self.capture = None
                                }
                                if self.fired.as_ref().is_some_and(|last| !same(last, &next)) {
                                    self.fired = None
                                }
                            }
                            if let Err(e) = self.highlight.show(Some(&next)) {
                                self.clear_target();
                                self.notice = e;
                                continue;
                            }
                            self.current = Some((next, t));
                        }
                        other => {
                            self.clear_target();
                            if let Err(e) = other {
                                self.notice = e
                            }
                        }
                    }
                }
            }
        }
        if let Some((p, t)) = self.live {
            if !self.lookup_pending
                && !self.action_pending
                && t.elapsed() <= FRESH
                && self
                    .last_lookup
                    .is_none_or(|last| last.elapsed() >= LOOKUP_INTERVAL)
            {
                if self
                    .desktop
                    .send
                    .try_send(Job::Look(self.desktop.id(), t, p))
                    .is_ok()
                {
                    self.lookup_pending = true;
                    self.last_lookup = Some(now)
                }
            }
        }
        if matches!(self.capture, Some((_, Anchor::Focused(_)))) {
            if self.focus_seen.is_none_or(|s| s.elapsed() > FRESH) {
                self.voice.cancel();
                self.capture = None;
                self.notice = "Focus check expired.".into()
            } else if !self.focus_pending
                && self
                    .focus_seen
                    .is_some_and(|s| s.elapsed() >= LOOKUP_INTERVAL)
            {
                if self
                    .desktop
                    .send
                    .try_send(Job::Focus(self.desktop.id(), now, None))
                    .is_ok()
                {
                    self.focus_pending = true
                }
            }
        }
        let marker = self.marker();
        if marker != self.last_marker {
            self.last_marker = marker;
            self.marker_since = now
        }
        if self.dwell && !self.voice_busy() && !self.action_pending {
            if marker.is_none() && self.anchor_since.elapsed() >= DWELL {
                if let Some(t) = self.eligible() {
                    if self.fired.as_ref().is_none_or(|f| !same(f, &t)) {
                        self.fired = Some(t.clone());
                        self.send_action(t, Action::Select)
                    }
                }
            }
        }
        while let Some(e) = self.voice.poll() {
            match e {
                VoiceEvent::Started => {
                    self.notice = "Listening. Toggle the same voice control to finish.".into()
                }
                VoiceEvent::Cancelled => {
                    self.anchor_since = now;
                    self.capture = None;
                    self.notice = "Voice cancelled; nothing sent.".into()
                }
                VoiceEvent::Error(e) => {
                    self.anchor_since = now;
                    self.capture = None;
                    self.notice = e
                }
                VoiceEvent::Transcript { mode, text } => self.transcript(mode, text),
            }
        }
    }
}
impl Drop for Oculus {
    fn drop(&mut self) {
        self.desktop.revoke();
        self.voice.cancel();
        if let Some(mut s) = self.vision.take() {
            s.stop()
        }
        let _ = self.highlight.show(None);
    }
}
