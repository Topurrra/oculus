//! Explicitly started, local-only camera → face/iris landmark pipeline.
//! No camera or model access on application startup.
use std::{path::PathBuf, time::Instant};

#[derive(Debug)]
pub struct LandmarkFrame {
    /// Time of host receipt of the camera frame, not completion of inference.
    pub timestamp: Instant,
    /// Unmirrored normalized image coordinates, in MediaPipe topology order.
    /// Empty means tracking is unsafe (no face, multiple faces, stale or invalid).
    pub landmarks: Vec<[f64; 2]>,
}

#[cfg(not(any(windows, target_os = "macos")))]
pub struct VisionStream;
#[cfg(not(any(windows, target_os = "macos")))]
impl VisionStream {
    pub fn start(_: u32, _: PathBuf) -> Result<Self, String> {
        Err("This camera provider requires Windows or macOS; no camera was opened.".into())
    }
    pub fn take_latest(&self) -> Option<LandmarkFrame> { None }
    pub fn status(&self) -> String { "Camera unavailable on this platform.".into() }
    pub fn stop(&mut self) {}
}

#[cfg(any(windows, target_os = "macos"))]
pub use native::VisionStream;

#[cfg(any(windows, target_os = "macos"))]
mod native {
    use super::*;
    use mediapipe::{FaceLandmarker, Image, ModelSource, Size, Timestamp};
    use nokhwa::{
        pixel_format::RgbFormat,
        utils::{CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType},
        Buffer, Camera,
    };
    use std::{
        num::NonZeroU32,
        panic::{catch_unwind, AssertUnwindSafe},
        sync::{atomic::{AtomicBool, Ordering}, Arc, Condvar, Mutex, MutexGuard},
        thread,
        time::Duration,
    };

    static OWNED: AtomicBool = AtomicBool::new(false);
    const MAX_AGE: Duration = Duration::from_millis(250);
    const MAX_PIXELS: u64 = 1920 * 1080;
    const LANDMARK_COUNT: usize = 478;

    // Both workers hold a lease. An unresponsive driver cannot be reopened
    // a second time just because the UI stopped its first session.
    struct Lease;
    impl Drop for Lease {
        fn drop(&mut self) { OWNED.store(false, Ordering::Release); }
    }

    struct Incoming { timestamp: Instant, raw: Buffer }
    struct State {
        stopped: bool,
        incoming: Option<Incoming>,
        latest: Option<LandmarkFrame>,
        // Set when a valid gaze was published; a stalled OS read must also
        // produce a loss event, even if no further frames arrive.
        last_good: Option<Instant>,
        status: String,
    }
    struct Shared { state: Mutex<State>, ready: Condvar }

    impl Shared {
        fn lock(&self) -> MutexGuard<'_, State> {
            self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
        }

        fn end(&self, message: String) {
            let mut s = self.lock();
            if !s.stopped {
                s.stopped = true;
                s.status = message;
                s.incoming = None;
                s.last_good = None;
                s.latest = Some(LandmarkFrame { timestamp: Instant::now(), landmarks: Vec::new() });
            }
            self.ready.notify_all();
        }

        fn publish(&self, timestamp: Instant, landmarks: Vec<[f64; 2]>, status: &str) {
            let mut s = self.lock();
            if !s.stopped {
                if s.status != status { s.status = status.into(); }
                s.last_good = (!landmarks.is_empty()).then_some(timestamp);
                s.latest = Some(LandmarkFrame { timestamp, landmarks });
            }
        }

        fn wait_frame(&self) -> Option<Incoming> {
            let s = self.lock();
            let mut s = self.ready.wait_while(s, |s| !s.stopped && s.incoming.is_none())
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if s.stopped { None } else { s.incoming.take() }
        }
    }

    pub struct VisionStream { shared: Arc<Shared> }

    impl VisionStream {
        pub fn start(camera_index: u32, model_path: PathBuf) -> Result<Self, String> {
            let dll = std::env::var_os("MEDIAPIPE_LIB").map(PathBuf::from).ok_or(
                "Set MEDIAPIPE_LIB to the absolute path of the verified MediaPipe library (see docs/vision.md)."
            )?;
            if !dll.is_absolute() || !dll.is_file() {
                return Err("MEDIAPIPE_LIB must point to an existing, trusted native library by absolute path.".into());
            }
            if let Some(abi) = std::env::var_os("MEDIAPIPE_ABI") {
                if abi != std::ffi::OsStr::new("v0_10_35") {
                    return Err("For the pinned native library, unset MEDIAPIPE_ABI or use v0_10_35.".into());
                }
            }
            let model_path = model_path.canonicalize().map_err(|e| format!("Cannot open landmark model: {e}"))?;
            if !model_path.is_file() { return Err("Select a local face_landmarker.task file.".into()); }
            OWNED.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .map_err(|_| "A previous camera session is active or still releasing its device.")?;
            let lease = Arc::new(Lease);
            let shared = Arc::new(Shared { state: Mutex::new(State {
                stopped: false, incoming: None, latest: None, last_good: None, status: "Loading face model…".into(),
            }), ready: Condvar::new() });
            // Request macOS permission on the caller's UI thread, following an
            // explicit Start gesture. The callback only signals; it never touches UI.
            #[cfg(target_os = "macos")]
            let permission = {
                let (tx, rx) = std::sync::mpsc::sync_channel(1);
                shared.lock().status = "Waiting for macOS camera permission…".into();
                nokhwa::nokhwa_initialize(move |allowed| { let _ = tx.try_send(allowed); });
                rx
            };
            let worker = Arc::clone(&shared);
            thread::Builder::new().name("oculus-face".into()).spawn(move || {
                let r = catch_unwind(AssertUnwindSafe(|| {
                    #[cfg(target_os = "macos")]
                    {
                        use std::sync::mpsc::RecvTimeoutError;
                        let started = Instant::now();
                        loop {
                            if worker.lock().stopped { return Ok(()); }
                            match permission.recv_timeout(Duration::from_millis(100)) {
                                Ok(true) => break,
                                Ok(false) => return Err("Camera permission denied. See Privacy & Security → Camera in System Settings.".into()),
                                Err(RecvTimeoutError::Timeout) if started.elapsed() < Duration::from_secs(120) => {}
                                Err(_) => return Err("Camera permission was not received. Check System Settings, then try Start again.".into()),
                            }
                        }
                        worker.lock().status = "Loading face model…".into();
                    }
                    infer(&worker, lease, camera_index, model_path)
                }));
                match r {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => worker.end(e),
                    Err(_) => worker.end("Vision worker stopped unexpectedly. Camera output is off.".into()),
                }
            }).map_err(|e| format!("Could not start vision worker: {e}"))?;
            Ok(Self { shared })
        }

        pub fn take_latest(&self) -> Option<LandmarkFrame> {
            let mut s = self.shared.lock();
            if s.last_good.is_some_and(|time| time.elapsed() > MAX_AGE) {
                s.last_good = None;
                s.latest = None;
                s.status = "No fresh camera frame; tracking paused.".into();
                return Some(LandmarkFrame { timestamp: Instant::now(), landmarks: Vec::new() });
            }
            s.latest.take()
        }

        pub fn status(&self) -> String { self.shared.lock().status.clone() }

        /// Never wait for blocking camera/driver calls on the application thread.
        pub fn stop(&mut self) { self.shared.end("Camera stopped.".into()); }
    }

    impl Drop for VisionStream {
        fn drop(&mut self) { self.stop(); }
    }

    fn infer(shared: &Arc<Shared>, lease: Arc<Lease>, index: u32, model: PathBuf) -> Result<(), String> {
        let mut detector = FaceLandmarker::builder(ModelSource::path(model))
            .num_faces(NonZeroU32::new(2).expect("2 is nonzero"))
            .output_blendshapes(false).output_transformation_matrixes(false)
            .build_for_video().map_err(|e| format!("Face model/runtime could not initialize: {e}"))?;
        {
            let mut s = shared.lock();
            if s.stopped { return Ok(()); }
            s.status = "Opening camera…".into();
        }
        let cam = Arc::clone(shared);
        let camera_lease = Arc::clone(&lease);
        thread::Builder::new().name("oculus-camera".into()).spawn(move || {
            let _lease = camera_lease;
            let r = catch_unwind(AssertUnwindSafe(|| capture(&cam, index)));
            match r {
                Ok(Ok(())) => {}
                Ok(Err(e)) => cam.end(e),
                Err(_) => cam.end("Camera worker stopped unexpectedly. Tracking is off.".into()),
            }
        }).map_err(|e| format!("Could not start camera thread: {e}"))?;

        let epoch = Instant::now();
        let mut last_ms = -1i64;
        while let Some(frame) = shared.wait_frame() {
            if frame.timestamp.elapsed() > MAX_AGE {
                shared.publish(frame.timestamp, Vec::new(), "Frame too old; tracking paused.");
                continue;
            }
            // Every received buffer is checked again in case the device changes format.
            let res = frame.raw.resolution();
            let pixels = u64::from(res.width()) * u64::from(res.height());
            if pixels == 0 || pixels > MAX_PIXELS {
                return Err("Camera exceeded the 1080p processing limit. Select another camera.".into());
            }
            let rgb = frame.raw.decode_image::<RgbFormat>().map_err(|e| format!("Decoding camera frame failed: {e}"))?;
            let image = Image::from_rgb(Size { width: rgb.width(), height: rgb.height() }, rgb.as_raw())
                .map_err(|e| format!("Preparing camera frame failed: {e}"))?;
            let ms = i64::try_from(frame.timestamp.saturating_duration_since(epoch).as_millis())
                .unwrap_or(i64::MAX).max(last_ms.saturating_add(1));
            last_ms = ms;
            let result = detector.detect_for_video(&image, Timestamp::from_millis(ms))
                .map_err(|e| format!("Landmark tracking stopped: {e}"))?;
            let (points, label) = match result.landmarks.as_slice() {
                [face] if face.len() == LANDMARK_COUNT => {
                    let points: Vec<[f64; 2]> = face.iter()
                        .map(|p| [f64::from(p.point.x()), f64::from(p.point.y())]).collect();
                    if frame.timestamp.elapsed() > MAX_AGE {
                        (Vec::new(), "Inference too slow for this frame; tracking paused.")
                    } else if points.iter().all(|p| p[0].is_finite() && p[1].is_finite()) {
                        (points, "Tracking one face.")
                    } else { (Vec::new(), "Invalid landmarks; tracking paused.") }
                }
                [] => (Vec::new(), "No face visible."),
                [_] => (Vec::new(), "Model did not return 478 landmarks."),
                _ => (Vec::new(), "Multiple faces visible; tracking paused."),
            };
            shared.publish(frame.timestamp, points, label);
        }
        Ok(())
    }

    fn capture(shared: &Shared, index: u32) -> Result<(), String> {
        // Request modest, decodable formats rather than the driver's absolute
        // highest resolution. Closest refuses formats unavailable on this camera.
        let mut chosen = None;
        let mut last_error = String::new();
        for format in [FrameFormat::YUYV, FrameFormat::NV12, FrameFormat::MJPEG, FrameFormat::RAWRGB] {
            if shared.lock().stopped { return Ok(()); }
            let request = RequestedFormat::new::<RgbFormat>(RequestedFormatType::Closest(
                CameraFormat::new_from(640, 480, format, 30)
            ));
            match Camera::new(CameraIndex::Index(index), request) {
                Ok(mut c) => {
                    let f = c.camera_format();
                    let px = u64::from(f.width()) * u64::from(f.height());
                    if px == 0 || px > MAX_PIXELS { last_error = "format outside 1080p limit".into(); continue; }
                    if shared.lock().stopped { return Ok(()); }
                    match c.open_stream() {
                        Ok(()) => { chosen = Some(c); break; }
                        Err(e) => last_error = e.to_string(),
                    }
                }
                Err(e) => last_error = e.to_string(),
            }
        }
        let mut camera = chosen.ok_or_else(|| format!("Could not open camera {index}: {last_error}"))?;
        while !shared.lock().stopped {
            let raw = camera.frame().map_err(|e| format!("Camera disconnected or frame read failed: {e}"))?;
            let arrival = Instant::now();
            let mut s = shared.lock();
            if s.stopped { break; }
            s.incoming.replace(Incoming { timestamp: arrival, raw });
            shared.ready.notify_one();
        }
        // Camera also closes on drop, including on read failure.
        let _ = camera.stop_stream();
        Ok(())
    }
}