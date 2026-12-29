// SPDX-License-Identifier: GPL-3.0-only
//! Native Windows controls: keyboard navigation, high-contrast system colors and
//! accessible labels. Only discrete, explicitly registered shortcuts, never a key hook.
use crate::{app::Oculus, voice::VoiceMode};
use std::{
    cell::RefCell,
    collections::VecDeque,
    path::PathBuf,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

const START: i32 = 11;
const PAUSE: i32 = 12;
const CONFIRM: i32 = 13;
const COMMAND: i32 = 14;
const DICTATE: i32 = 15;
const CANCEL: i32 = 16;
const HOT: i32 = 17;
const DWELL: i32 = 18;
const GAZE: i32 = 19;
const VOICE: i32 = 20;
const REMEMBER: i32 = 21;
const MODEL: i32 = 30;
const CAMERA: i32 = 31;
const INFO: i32 = 32;
const TARGET: i32 = 33;
const NOTICE: i32 = 34;
const HOTKEYS: [(i32, u32); 4] = [
    (CONFIRM, 0x20),
    (COMMAND, b'R' as u32),
    (DICTATE, b'D' as u32),
    (PAUSE, b'P' as u32),
];
thread_local! {static EVENTS:RefCell<VecDeque<i32>>=RefCell::new(VecDeque::new());}
fn post(id: i32) {
    EVENTS.with(|q| q.borrow_mut().push_back(id));
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
unsafe extern "system" fn wndproc(w: HWND, m: u32, p: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_COMMAND if (p >> 16) == 0 => {
            post((p as u16) as i32);
            0
        }
        WM_HOTKEY => {
            post(p as i32);
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(w, m, p, l),
    }
}
fn txt(w: HWND) -> String {
    unsafe {
        let n = GetWindowTextLengthW(w).clamp(0, 32767);
        let mut v = vec![0; n as usize + 1];
        let len = GetWindowTextW(w, v.as_mut_ptr(), n + 1);
        String::from_utf16_lossy(&v[..len.max(0) as usize])
    }
}
fn set(w: HWND, s: &str) {
    if txt(w) != s {
        unsafe {
            SetWindowTextW(w, wide(s).as_ptr());
        }
    }
}
fn child(w: HWND, id: i32) -> HWND {
    unsafe { GetDlgItem(w, id) }
}
fn check(w: HWND, id: i32, on: bool) {
    unsafe {
        SendMessageW(child(w, id), BM_SETCHECK, on as usize, 0);
    }
}
fn checked(w: HWND, id: i32) -> bool {
    unsafe { SendMessageW(child(w, id), BM_GETCHECK, 0, 0) == 1 }
}
fn scale(n: i32, dpi: u32) -> i32 {
    (n as i64 * dpi as i64 / 96) as i32
}
struct Layout {
    w: HWND,
    dpi: u32,
    font: HGDIOBJ,
}
impl Layout {
    fn ctrl(
        &self,
        id: i32,
        class: &str,
        text: &str,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        h: i32,
    ) -> Result<HWND, String> {
        unsafe {
            let ctl = CreateWindowExW(
                if class == "EDIT" { WS_EX_CLIENTEDGE } else { 0 },
                wide(class).as_ptr(),
                wide(text).as_ptr(),
                WS_VISIBLE | WS_CHILD | style,
                scale(x, self.dpi),
                scale(y, self.dpi),
                scale(width, self.dpi),
                scale(h, self.dpi),
                self.w,
                id as usize as HMENU,
                GetModuleHandleW(null()),
                null(),
            );
            if ctl.is_null() {
                return Err(format!("Could not create control {id}."));
            }
            SendMessageW(ctl, WM_SETFONT, self.font as usize, 1);
            Ok(ctl)
        }
    }
    fn label(&self, id: i32, s: &str, x: i32, y: i32, w: i32, h: i32) -> Result<(), String> {
        self.ctrl(id, "STATIC", s, 0, x, y, w, h).map(|_| ())
    }
    fn button(&self, id: i32, s: &str, x: i32, y: i32, w: i32) -> Result<(), String> {
        self.ctrl(id, "BUTTON", s, WS_TABSTOP, x, y, w, 31)
            .map(|_| ())
    }
    fn checkbox(&self, id: i32, s: &str, x: i32, y: i32, w: i32) -> Result<(), String> {
        self.ctrl(
            id,
            "BUTTON",
            s,
            WS_TABSTOP | BS_AUTOCHECKBOX as u32,
            x,
            y,
            w,
            24,
        )
        .map(|_| ())
    }
    fn edit(&self, id: i32, s: &str, x: i32, y: i32, w: i32) -> Result<(), String> {
        self.ctrl(
            id,
            "EDIT",
            s,
            WS_TABSTOP | ES_AUTOHSCROLL as u32,
            x,
            y,
            w,
            24,
        )
        .map(|_| ())
    }
}
struct Keys {
    w: HWND,
    active: bool,
}
impl Keys {
    fn off(&mut self) {
        if self.active {
            unsafe {
                for (id, _) in HOTKEYS {
                    UnregisterHotKey(self.w, id);
                }
            }
        }
        self.active = false
    }
    fn on(&mut self) -> Result<(), String> {
        if self.active {
            return Ok(());
        }
        let mut made = Vec::new();
        unsafe {
            for (id, k) in HOTKEYS {
                if RegisterHotKey(self.w, id, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, k) == 0 {
                    for i in made {
                        UnregisterHotKey(self.w, i);
                    }
                    return Err(
                        "A shortcut is already in use. No shortcuts were registered.".into(),
                    );
                }
                made.push(id);
            }
        }
        self.active = true;
        Ok(())
    }
}
impl Drop for Keys {
    fn drop(&mut self) {
        self.off()
    }
}
struct Marker {
    w: HWND,
    last: Option<[i32; 2]>,
}
impl Marker {
    fn new() -> Result<Self, String> {
        unsafe {
            // Unowned and nonactivating, in primary screen coordinates. The small cross
            // center (not a border of the main window) is the calibration reference.
            let w = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT,
                wide("STATIC").as_ptr(),
                wide("+").as_ptr(),
                WS_POPUP | WS_BORDER | 1 | 0x200,
                0,
                0,
                37,
                37,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            if w.is_null() {
                Err("Could not create the calibration marker.".into())
            } else {
                Ok(Self { w, last: None })
            }
        }
    }
    fn show(&mut self, p: Option<[f64; 2]>) {
        let next = p.map(|[x, y]| [x.round() as i32, y.round() as i32]);
        if next == self.last {
            return;
        }
        unsafe {
            match next {
                Some([x, y]) => {
                    SetWindowPos(
                        self.w,
                        HWND_TOPMOST,
                        x - 18,
                        y - 18,
                        37,
                        37,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                }
                None => {
                    ShowWindow(self.w, SW_HIDE);
                }
            }
        }
        self.last = next
    }
}
impl Drop for Marker {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.w);
        }
    }
}
pub fn fatal(message: &str) {
    unsafe {
        MessageBoxW(
            null_mut(),
            wide(message).as_ptr(),
            wide("Oculus").as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}
pub fn run() -> Result<(), String> {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let h = GetModuleHandleW(null());
        let name = wide("OculusAssistControlWindow");
        let cls = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: h,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: (COLOR_BTNFACE + 1) as usize as HBRUSH,
            lpszClassName: name.as_ptr(),
            ..std::mem::zeroed()
        };
        if RegisterClassW(&cls) == 0 {
            return Err("Could not register the control window.".into());
        }
        let dpi = GetDpiForSystem().max(96);
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut frame = RECT {
            left: 0,
            top: 0,
            right: scale(590, dpi),
            bottom: scale(517, dpi),
        };
        AdjustWindowRectExForDpi(&mut frame, style, 0, 0, dpi);
        let w = CreateWindowExW(
            WS_EX_CONTROLPARENT,
            name.as_ptr(),
            wide("Oculus ? Gaze and voice").as_ptr(),
            style,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            frame.right - frame.left,
            frame.bottom - frame.top,
            null_mut(),
            null_mut(),
            h,
            null(),
        );
        if w.is_null() {
            return Err("Could not open the Oculus window.".into());
        }
        let mut app = Oculus::new();
        let mut marker = Marker::new()?;
        let l = Layout {
            w,
            dpi,
            font: GetStockObject(DEFAULT_GUI_FONT),
        };
        l.label(101, "OCULUS    /    DESKTOP CONTROL", 16, 12, 557, 23)?;
        l.label(INFO, "Starting control panel.", 16, 38, 557, 36)?;
        l.checkbox(GAZE, "&Gaze enabled", 16, 78, 163)?;
        l.checkbox(VOICE, "&Voice enabled", 179, 78, 150)?;
        l.checkbox(REMEMBER, "Open camera on future launches", 329, 78, 245)?;
        l.label(102, "Face landmark &model (.task)", 16, 111, 432, 20)?;
        l.edit(MODEL, &app.model_path.to_string_lossy(), 16, 133, 432)?;
        l.label(103, "Camera &index", 460, 111, 108, 20)?;
        l.edit(CAMERA, &app.camera_index.to_string(), 460, 133, 108)?;
        l.button(START, "Start &camera", 16, 172, 132)?;
        l.button(PAUSE, "&Pause all", 156, 172, 132)?;
        l.button(CONFIRM, "Con&firm / select", 296, 172, 132)?;
        l.button(CANCEL, "Cancel action", 436, 172, 132)?;
        l.checkbox(HOT, "Use global shortcuts (Ctrl + Alt)", 16, 215, 275)?;
        l.checkbox(DWELL, "Select by dwell (hold 1.8 seconds)", 293, 215, 279)?;
        l.label(
            104,
            "Space: confirm / select    R: command    D: dictate    P: pause",
            16,
            245,
            553,
            22,
        )?;
        l.label(105,"In another app, use the shortcuts or dwell. During calibration, confirm each marker explicitly.",16,272,553,36)?;
        l.button(COMMAND, "Start command", 16, 315, 268)?;
        l.button(DICTATE, "Start dictation", 296, 315, 272)?;
        l.label(
            106,
            "Say select, focus, scroll up, scroll down, pause or cancel. Dictation is text only.",
            16,
            355,
            555,
            36,
        )?;
        l.label(TARGET, "No eligible target", 16, 400, 554, 42)?;
        l.label(NOTICE, "", 16, 451, 554, 57)?;
        let mut keys = Keys { w, active: false };
        check(w, GAZE, app.gaze_enabled);
        check(w, VOICE, app.voice_enabled);
        check(w, REMEMBER, app.remember_camera);
        check(w, DWELL, app.dwell);
        ShowWindow(w, SW_SHOW);
        SetFocus(child(w, MODEL));
        let id = SetTimer(w, 1, 32, None);
        if id == 0 {
            return Err("Could not start the UI timer.".into());
        }
        let mut message: MSG = std::mem::zeroed();
        let mut responsive = true;
        let mut pause_generation = app.pause_generation();
        loop {
            let result = GetMessageW(&mut message, null_mut(), 0, 0);
            if result == 0 {
                break;
            }
            if result < 0 {
                return Err("The Windows event loop stopped.".into());
            }
            let tick = message.hwnd == w && message.message == WM_TIMER;
            // A delayed switch event must not apply to whatever happens to be focused now.
            if message.message == WM_HOTKEY && message.wParam as i32 != PAUSE {
                if windows_sys::Win32::System::SystemInformation::GetTickCount()
                    .wrapping_sub(message.time)
                    > 250
                {
                    continue;
                }
            }
            if IsDialogMessageW(w, &message) == 0 {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            while let Some(id) = EVENTS.with(|q| q.borrow_mut().pop_front()) {
                match id {
                    START => match txt(child(w, CAMERA)).trim().parse::<u32>() {
                        Ok(i) => app.start(
                            i,
                            PathBuf::from(txt(child(w, MODEL)).trim().trim_matches('"')),
                        ),
                        Err(_) => app.notice = "Enter a nonnegative numeric camera index.".into(),
                    },
                    PAUSE => {
                        app.pause();
                        keys.off();
                        check(w, HOT, false);
                    }
                    CANCEL => app.cancel(),
                    CONFIRM => app.confirm(),
                    COMMAND => app.toggle_voice(VoiceMode::Command),
                    DICTATE => app.toggle_voice(VoiceMode::Dictation),
                    DWELL => app.set_dwell(checked(w, DWELL)),
                    GAZE => app.set_gaze_enabled(checked(w, GAZE)),
                    VOICE => app.set_voice_enabled(checked(w, VOICE)),
                    REMEMBER => app.set_remember_camera(checked(w, REMEMBER)),
                    HOT => {
                        if checked(w, HOT) {
                            if let Err(e) = keys.on() {
                                app.notice = e;
                                check(w, HOT, false)
                            }
                        } else {
                            keys.off()
                        }
                    }
                    _ => {}
                }
            }
            if tick {
                app.tick();
                if app.pause_generation() != pause_generation {
                    pause_generation = app.pause_generation();
                    keys.off();
                    check(w, HOT, false);
                }
                let busy = app.running() || app.voice_busy();
                if responsive != busy {
                    SetTimer(w, 1, if busy { 32 } else { 180 }, None);
                    responsive = busy
                }
                EnableWindow(
                    child(w, REMEMBER),
                    i32::from(app.running() || app.remember_camera),
                );
                marker.show(app.marker());
                set(child(w, INFO), &app.status());
                let dwell = if app.dwell {
                    format!("    |    Dwell {}%", (100.0 * app.dwell_progress()) as u32)
                } else {
                    String::new()
                };
                set(
                    child(w, TARGET),
                    &format!("Target: {}{}", app.target_label(), dwell),
                );
                set(child(w, NOTICE), &app.notice);
                check(w, DWELL, app.dwell);
                check(w, REMEMBER, app.remember_camera);
                set(
                    child(w, COMMAND),
                    if app.voice_mode() == Some(VoiceMode::Command) {
                        "Finish command"
                    } else {
                        "Start command"
                    },
                );
                set(
                    child(w, DICTATE),
                    if app.voice_mode() == Some(VoiceMode::Dictation) {
                        "Finish dictation"
                    } else {
                        "Start dictation"
                    },
                );
            }
        }
        Ok(())
    }
}
