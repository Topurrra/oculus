//! Explicit, local Hex control (wire v6); no process launch, recorder or global shortcut.
use serde_json::Value;
use std::{
    fs::File, io::{Read, Write}, net::{Ipv4Addr, SocketAddr, TcpStream},
    path::PathBuf, sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc},
    thread, time::{Duration, Instant},
};

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum VoiceMode { Command, Dictation }

// Deliberately no Debug: a derived formatter would print the transcript.
pub enum VoiceEvent {
    Started,
    Transcript { mode: VoiceMode, text: String },
    Error(String),
    Cancelled,
}

enum Signal { Stop, Cancel }
struct Active {
    signals: mpsc::Sender<Signal>,
    events: mpsc::Receiver<VoiceEvent>,
    cancelled: Arc<AtomicBool>,
    finishing: bool,
    worker: thread::JoinHandle<()>,
}

#[derive(Default)]
pub struct HexVoice { active: Option<Active> }

impl HexVoice {
    pub fn new() -> Self { Self::default() }

    pub fn start(&mut self, mode: VoiceMode) -> Result<(), String> {
        if self.active.is_some() { return Err("Finish or cancel the current voice session first.".into()); }
        let (tx, rx) = mpsc::channel();
        let (out, events) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancelled);
        let worker = thread::Builder::new().name("oculus-hex".into()).spawn(move || {
            let result = session(mode, rx, &out, &flag).unwrap_or_else(|s| VoiceEvent::Error(s.into()));
            let _ = out.send(result);
        }).map_err(|_| "Could not start the voice worker.".to_owned())?;
        self.active = Some(Active { signals: tx, events, cancelled, finishing: false, worker });
        Ok(())
    }

    pub fn stop(&mut self) -> Result<(), String> {
        let a = self.active.as_mut().ok_or("No voice session is active.")?;
        if a.finishing { return Err("The voice session is already finishing.".into()); }
        a.signals.send(Signal::Stop).map_err(|_| "The voice session has ended.")?;
        a.finishing = true;
        Ok(())
    }

    pub fn cancel(&mut self) {
        if let Some(a) = &mut self.active {
            if !a.cancelled.swap(true, Ordering::AcqRel) {
                a.finishing = true;
                let _ = a.signals.send(Signal::Cancel);
            }
        }
    }

    pub fn poll(&mut self) -> Option<VoiceEvent> {
        let a = self.active.as_ref()?;
        let result = match a.events.try_recv() {
            Ok(VoiceEvent::Started) if a.cancelled.load(Ordering::Acquire) => return None,
            Ok(VoiceEvent::Started) => return Some(VoiceEvent::Started),
            Ok(VoiceEvent::Transcript { .. }) if a.cancelled.load(Ordering::Acquire) => VoiceEvent::Cancelled,
            Ok(v) => v,
            Err(mpsc::TryRecvError::Empty) => return None,
            Err(mpsc::TryRecvError::Disconnected) =>
                VoiceEvent::Error("Voice worker disconnected. Check the Hex recording indicator.".into()),
        };
        if let Some(a) = self.active.take() { let _ = a.worker.join(); }
        Some(result)
    }

    pub fn is_busy(&self) -> bool { self.active.is_some() }
}

impl Drop for HexVoice {
    fn drop(&mut self) {
        self.cancel();
        // Give an owned recording a chance to close before process teardown. Every I/O
        // operation has a deadline; a stuck/missing host must never freeze the window.
        if let Some(a) = self.active.take() {
            let due = Instant::now() + Duration::from_millis(1500);
            while !a.worker.is_finished() && Instant::now() < due { thread::sleep(Duration::from_millis(15)); }
            if a.worker.is_finished() { let _ = a.worker.join(); }
        }
    }
}

type R<T> = Result<T, &'static str>;
const CONTROL: Duration = Duration::from_secs(4);
const TRANSCRIBE: Duration = Duration::from_secs(30);
const RECORD: Duration = Duration::from_secs(90);
const LOST: &str = "Cannot establish which Hex recording is active. Nothing else was sent. Check Hex's recording indicator and cancel there if needed.";
const UNCERTAIN: &str = "Hex did not confirm the recording request. Check its recording indicator and cancel there if needed.";
const NO_HOST: &str = "Open your local Hex desktop app and finish microphone/model setup first.";
const STATUS: &str = "Unsupported Hex status. This adapter requires local control protocol v6.";
const IO_FAIL: &str = "Lost contact with Hex or exceeded the response deadline.";
const MAX_BODY: usize = 128 * 1024;
const MAX_HEADER: usize = 8192;
const MAX_TEXT: usize = 16 * 1024;

struct Host { port: u16, pid: u32, token: String }
fn discover() -> R<Host> {
    #[cfg(windows)]
    let root = PathBuf::from(std::env::var_os("APPDATA").ok_or(NO_HOST)?);
    #[cfg(target_os="macos")]
    let root = PathBuf::from(std::env::var_os("HOME").ok_or(NO_HOST)?).join("Library/Application Support");
    #[cfg(not(any(target_os="macos", windows)))]
    let root: PathBuf = return Err("The native voice adapter currently supports macOS and Windows.");
    #[cfg(windows)] {
        use std::os::windows::fs::MetadataExt;
        use std::path::{Component, Prefix};
        if !root.is_absolute() || !matches!(root.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_))) {
            return Err("Voice requires a local, non-redirected Windows Hex profile.");
        }
        // No discovery path override, junction, symlink or network profile.
        let file = root.join("hex").join("local-api.json");
        for p in file.ancestors() {
            if std::fs::symlink_metadata(p).map_err(|_| NO_HOST)?.file_attributes() & 0x400 != 0 {
                return Err("Hex discovery must be in your local profile, not a link or junction.");
            }
        }
    }
    let file = File::open(root.join("hex").join("local-api.json")).map_err(|_| NO_HOST)?;
    #[cfg(target_os="macos")] {
        use std::os::unix::fs::MetadataExt;
        let path = root.join("hex/local-api.json");
        let meta = file.metadata().map_err(|_| NO_HOST)?;
        unsafe extern "C" { fn geteuid() -> u32; }
        // Require the OS-user-owned, private regular discovery file. Do not accept
        // arbitrary config paths, shared files, or a link to another location.
        if !root.is_absolute() || !meta.is_file() || meta.mode() & 0o077 != 0 ||
            meta.uid() != unsafe { geteuid() } || path.ancestors().any(|p|
                std::fs::symlink_metadata(p).map_or(true, |m| m.file_type().is_symlink())) {
            return Err("Hex discovery must be an owner-only, local file in your macOS profile.");
        }
    }
    let mut raw = Vec::new();
    file.take(8193).read_to_end(&mut raw).map_err(|_| NO_HOST)?;
    if raw.len() > 8192 { return Err(NO_HOST); }
    let data: Value = serde_json::from_slice(&raw).map_err(|_| NO_HOST)?;
    let pid = data["pid"].as_u64().and_then(|v|u32::try_from(v).ok()).filter(|v| *v != 0).ok_or(NO_HOST)?;
    let port = data["port"].as_u64().and_then(|v|u16::try_from(v).ok()).filter(|v| *v != 0).ok_or(NO_HOST)?;
    let token = data["token"].as_str().filter(|s| (1..=1024).contains(&s.len()) &&
        s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._~+/=".contains(&b))).ok_or(NO_HOST)?.to_owned();
    Ok(Host { pid, port, token })
}

// Validate the destination *before* sending the local bearer. Reject wildcard listeners,
// reused ports and a process in a different desktop session. No write/process rights.
#[cfg(windows)]
fn valid_listener(h: &Host) -> bool {
    use std::{ffi::c_void, ptr};
    #[link(name="iphlpapi")]
    unsafe extern "system" {
        fn GetExtendedTcpTable(table: *mut c_void, bytes: *mut u32, sort: i32, family: u32, class: i32, reserved: u32) -> u32;
    }
    #[link(name="kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn QueryFullProcessImageNameW(process: *mut c_void, flags: u32, name: *mut u16, size: *mut u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn ProcessIdToSessionId(pid: u32, session: *mut u32) -> i32;
    }
    // The Windows API reports table length in bytes; Vec<u32> ensures DWORD alignment.
    let (mut s1, mut s2, mut bytes) = (0u32,0u32,0u32);
    unsafe {
        if ProcessIdToSessionId(h.pid, &mut s1) == 0 ||
            ProcessIdToSessionId(std::process::id(), &mut s2) == 0 || s1 != s2 { return false; }
        let ph = OpenProcess(0x1000, 0, h.pid); // PROCESS_QUERY_LIMITED_INFORMATION
        if ph.is_null() { return false; }
        let mut name = vec![0u16; 32768];
        let mut len = name.len() as u32;
        let ok = QueryFullProcessImageNameW(ph, 0, name.as_mut_ptr(), &mut len);
        CloseHandle(ph);
        if ok == 0 || len as usize > name.len() { return false; }
        let path = String::from_utf16_lossy(&name[..len as usize]);
        if !path.rsplit(['\\','/']).next().is_some_and(|s| s.eq_ignore_ascii_case("hex.exe")) { return false; }
        const AF_INET: u32 = 2;
        const LISTENERS: i32 = 3;
        let rc = GetExtendedTcpTable(ptr::null_mut(), &mut bytes, 0, AF_INET, LISTENERS, 0);
        if rc != 122 || !(4..=4*1024*1024).contains(&bytes) { return false; } // ERROR_INSUFFICIENT_BUFFER
        let mut buf = vec![0u32; (bytes as usize).div_ceil(4)];
        if GetExtendedTcpTable(buf.as_mut_ptr().cast(), &mut bytes, 0, AF_INET, LISTENERS, 0) != 0 { return false; }
        let n = buf[0] as usize;
        if n > (buf.len()-1)/6 { return false; }
        buf[1..1+n*6].chunks_exact(6).any(|r|
            r[0]==2 && r[1].to_ne_bytes()==[127,0,0,1] && u16::from_be(r[2] as u16)==h.port && r[5]==h.pid)
    }
}
#[cfg(target_os="macos")]
fn valid_listener(h: &Host) -> bool {
    use std::ffi::c_void;
    #[link(name="proc")]
    unsafe extern "C" { fn proc_pidpath(pid: i32, buf: *mut c_void, size: u32) -> i32; }
    unsafe extern "C" { fn kill(pid: i32, signal: i32) -> i32; }
    let Ok(pid) = i32::try_from(h.pid) else { return false };
    let mut buf = [0u8;4096];
    // Signal zero performs only an existence/permission check.
    if unsafe { kill(pid, 0) } != 0 { return false; }
    let len = unsafe { proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    if len <= 0 { return false; }
    let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
    buf[..end].ends_with(b"/Hex.app/Contents/MacOS/hex")
}
#[cfg(not(any(windows, target_os="macos")))]
fn valid_listener(_: &Host) -> bool { false }

impl Host {
    fn check(&self) -> R<()> {
        let now = discover()?;
        if now.pid != self.pid || now.port != self.port || now.token != self.token || !valid_listener(self) { return Err(LOST); }
        Ok(())
    }

    // Hex returns one fixed-size JSON envelope, never a stream, redirect or gzip.
    // Static bodies only. No DNS, external URL parsing, proxies, shell or bearer logging.
    fn call(&self, body: &'static str, budget: Duration, abort: Option<&AtomicBool>) -> R<Value> {
        self.check()?;
        let due = Instant::now() + budget;
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        let mut sock = TcpStream::connect_timeout(&addr, Duration::from_millis(700)).map_err(|_| IO_FAIL)?;
        sock.set_write_timeout(Some(Duration::from_millis(700))).map_err(|_| IO_FAIL)?;
        sock.set_read_timeout(Some(Duration::from_millis(160))).map_err(|_| IO_FAIL)?;
        let head = format!("POST /control HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
            self.port, self.token, body.len());
        sock.write_all(head.as_bytes()).and_then(|_| sock.write_all(body.as_bytes())).map_err(|_| IO_FAIL)?;
        let mut bytes = Vec::with_capacity(4096);
        let mut buf = [0u8;4096];
        let mut frame: Option<(usize,usize)> = None;
        loop {
            if Instant::now() >= due || abort.is_some_and(|f| f.load(Ordering::Acquire)) { return Err(IO_FAIL); }
            match sock.read(&mut buf) {
                Ok(0) => return Err(IO_FAIL),
                Ok(n) => bytes.extend_from_slice(&buf[..n]),
                Err(e) if matches!(e.kind(),std::io::ErrorKind::TimedOut|std::io::ErrorKind::WouldBlock|std::io::ErrorKind::Interrupted) => continue,
                Err(_) => return Err(IO_FAIL),
            }
            if bytes.len() > MAX_HEADER + MAX_BODY { return Err("Hex response exceeded the local size limit."); }
            if frame.is_none() {
                if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                    if end+4 > MAX_HEADER { return Err(IO_FAIL); }
                    let header = std::str::from_utf8(&bytes[..end]).map_err(|_| IO_FAIL)?;
                    let mut lines = header.split("\r\n");
                    if lines.next().and_then(|s|s.split_whitespace().nth(1)) != Some("200") { return Err(IO_FAIL); }
                    let mut size = None;
                    for line in lines {
                        let (name, value) = line.split_once(':').ok_or(IO_FAIL)?;
                        if name.eq_ignore_ascii_case("transfer-encoding") { return Err(IO_FAIL); }
                        if name.eq_ignore_ascii_case("content-length") {
                            if size.is_some() { return Err(IO_FAIL); }
                            size = Some(value.trim().parse::<usize>().map_err(|_| IO_FAIL)?);
                        }
                    }
                    let len = size.ok_or(IO_FAIL)?;
                    if len > MAX_BODY { return Err("Hex response exceeded the local size limit."); }
                    frame = Some((end+4,len));
                } else if bytes.len() >= MAX_HEADER { return Err(IO_FAIL); }
            }
            if let Some((start,len)) = frame {
                if bytes.len() >= start+len {
                    let reply: Value = serde_json::from_slice(&bytes[start..start+len]).map_err(|_| STATUS)?;
                    if reply["version"].as_u64() != Some(6) { return Err(STATUS); }
                    return Ok(reply);
                }
            }
        }
    }

    fn status(&self) -> R<Value> {
        let s = self.call(STATUS_CMD, CONTROL, None)?;
        if s["status"] != "status" || s["pid"].as_u64() != Some(self.pid as u64) { return Err(STATUS); }
        Ok(s)
    }
    fn preflight(&self) -> R<()> {
        let s = self.status()?;
        if s.pointer("/capture/state").and_then(Value::as_str) != Some("idle") ||
           s.pointer("/meeting/state").and_then(Value::as_str) != Some("idle") ||
           s.pointer("/capture/pending_jobs").and_then(Value::as_u64) != Some(0) {
            return Err("Hex is busy or its capture state is unknown. Finish that session first.");
        }
        if !s["remote"].is_null() && s.pointer("/remote/use_for/dictation").and_then(Value::as_bool)!=Some(false) {
            return Err("Turn off remote dictation in Hex. Oculus requires a local speech model.");
        }
        if s.pointer("/listener/running").and_then(Value::as_bool)!=Some(true) ||
           s.pointer("/model/installed").and_then(Value::as_bool)!=Some(true) ||
           s.pointer("/permissions/microphone").and_then(Value::as_str)!=Some("ready") {
            return Err(NO_HOST);
        }
        Ok(())
    }
    fn recording(&self) -> R<bool> {
        let s=self.status()?;
        Ok(s["capture"]["state"] == "recording" && s["capture"]["recording"] == "dictation" &&
            s["meeting"]["state"] == "idle" && (s["remote"].is_null() || s["remote"]["use_for"]["dictation"] == false))
    }
}

const STATUS_CMD: &str = r#"{"version":6,"command":"status"}"#;
const START: &str = r#"{"version":6,"command":"dictation","action":"start","raw":true}"#;
const START_PRINT: &str = r#"{"version":6,"command":"dictation","action":"start","raw":true,"print":true}"#;
const STOP_PRINT: &str = r#"{"version":6,"command":"dictation","action":"stop","print":true}"#;
const CANCEL: &str = r#"{"version":6,"command":"dictation","action":"cancel"}"#;

fn transcript(v: Value, mode: VoiceMode, flag: &AtomicBool) -> R<VoiceEvent> {
    if flag.load(Ordering::Acquire) { return Ok(VoiceEvent::Cancelled); }
    if v["status"] == "error" && v["code"] == "no-speech" { return Err("No speech was detected."); }
    if v["status"] != "transcript" { return Err("Hex returned no transcript."); }
    let t = v["text"].as_str().ok_or("Hex returned no usable text.")?.trim();
    if t.is_empty() { return Err("No speech was detected."); }
    if t.len() > MAX_TEXT { return Err("Dictation was too long. Try a shorter phrase."); }
    if t.chars().any(|c| c.is_control() && !matches!(c,'\n'|'\r'|'\t')) {
        return Err("Discarded transcript containing unexpected control characters.");
    }
    Ok(VoiceEvent::Transcript { mode, text: t.to_owned() })
}

struct EndRead(Arc<AtomicBool>);
impl Drop for EndRead { fn drop(&mut self) { self.0.store(true, Ordering::Release); } }

fn session(mode: VoiceMode, rx: mpsc::Receiver<Signal>, out: &mpsc::Sender<VoiceEvent>, flag: &AtomicBool) -> R<VoiceEvent> {
    if flag.load(Ordering::Acquire) { return Ok(VoiceEvent::Cancelled); }
    let host = Arc::new(discover()?);
    host.preflight()?;
    if flag.load(Ordering::Acquire) { return Ok(VoiceEvent::Cancelled); }
    // macOS's print-only start owns its final transcript, even if the Hex shortcut
    // ends it. The worker response is delivered here, never pasted or sent to a shell.
    let end_read = EndRead(Arc::new(AtomicBool::new(false)));
    let printed = if cfg!(target_os="macos") {
        let h = Arc::clone(&host);
        let abort = Arc::clone(&end_read.0);
        let (tx, printed) = mpsc::channel();
        thread::Builder::new().name("oculus-hex-print".into()).spawn(move || {
            let reply=h.call(START_PRINT, RECORD + TRANSCRIBE + CONTROL, Some(&abort));
            let _=tx.send(reply);
        }).map_err(|_| "Could not start the print-only Hex worker.")?;
        Some(printed)
    } else {
        let reply = host.call(START, CONTROL, None).map_err(|_| UNCERTAIN)?;
        if reply["status"]!="done" || reply["changed"]!=true {
            return Err("Hex did not start a fresh dictation. No stop or cancel was sent.");
        }
        None
    };
    let start_deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if let Some(p) = &printed {
            match p.try_recv() {
                Ok(Ok(v)) if v["status"] == "error" => return Err("Hex refused the print-only start. No existing session was changed."),
                Ok(Ok(_)) => return Ok(VoiceEvent::Cancelled),
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => return Err(UNCERTAIN),
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if host.recording().map_err(|_| UNCERTAIN)? { break; }
        if Instant::now() >= start_deadline { return Err(UNCERTAIN); }
        thread::sleep(Duration::from_millis(80));
    }
    let _=out.send(VoiceEvent::Started);
    let end = Instant::now() + RECORD;
    let mut last_probe = Instant::now();
    loop {
        let intent = if flag.load(Ordering::Acquire) || Instant::now() >= end {
            Some(Signal::Cancel)
        } else {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(s) => Some(s), Err(mpsc::RecvTimeoutError::Disconnected)=>Some(Signal::Cancel),
                Err(mpsc::RecvTimeoutError::Timeout)=>None,
            }
        };
        if let Some(p) = &printed {
            match p.try_recv() {
                Ok(Ok(_)) => return Ok(VoiceEvent::Cancelled), // shortcut/mic loss: no explicit Oculus stop
                Ok(Err(_)) | Err(mpsc::TryRecvError::Disconnected) => return Err(LOST),
                Err(mpsc::TryRecvError::Empty)=>{}
            }
        }
        if intent.is_some() || last_probe.elapsed() >= Duration::from_secs(2) {
            if !host.recording().map_err(|_| LOST)? { return Err(LOST); }
            last_probe = Instant::now();
        }
        match intent {
            Some(Signal::Cancel) => {
                let v=host.call(CANCEL, CONTROL, None).map_err(|_| UNCERTAIN)?;
                if v["status"]!="done" || v["changed"]!=true { return Err(LOST); }
                return Ok(VoiceEvent::Cancelled);
            }
            Some(Signal::Stop) => {
                if flag.load(Ordering::Acquire) { continue; }
                // On macOS this replies "done"; only the start call may return this session's text.
                let result=host.call(STOP_PRINT,TRANSCRIBE,Some(flag));
                if flag.load(Ordering::Acquire) { return Ok(VoiceEvent::Cancelled); }
                let reply=result.map_err(|_|"No print response from Hex. Check its indicator; no paste was requested.")?;
                if let Some(p)=printed {
                    if reply["status"]!="done" { return Err("Hex did not confirm the print-only stop."); }
                    let limit=Instant::now()+TRANSCRIBE;
                    loop {
                        if flag.load(Ordering::Acquire) { return Ok(VoiceEvent::Cancelled); }
                        if Instant::now()>=limit { return Err("Hex timed out transcribing this phrase."); }
                        match p.recv_timeout(Duration::from_millis(100)) {
                            Ok(Ok(v)) => return transcript(v,mode,flag), Ok(Err(_))|Err(mpsc::RecvTimeoutError::Disconnected)=>return Err(IO_FAIL),
                            Err(mpsc::RecvTimeoutError::Timeout)=>{}
                        }
                    }
                }
                return transcript(reply,mode,flag);
            }
            None => {}
        }
    }
}
