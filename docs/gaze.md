# Gaze and calibration

The Rust estimator consumes **one face with 478 normalized MediaPipe Face Landmarker points**, including both irises. It does not run a camera or face model itself. A different mesh, missing iris points, mirrored input on only part of the pipeline, or multiple faces is not supported. Camera images and landmark history are not written to disk by this module.

## How to use it

1. Set the active display width/height in the same screen units used by the desktop backend: **physical pixels on Windows**, **logical points on macOS** (no extra Retina scaling). Give the estimator the camera sample time from the same monotonic clock on every frame.
2. Display the target returned by `calibration_target()`. The user looks at the dot, then deliberately confirms by the app's available key/switch. `confirm_calibration()` accepts only a recent stable sample window.
3. Nine positions fit a screen mapping. Three different positions validate it and do not enter the fit. Failed validation asks for another confirmation; two failures on the same position reset calibration. A calibration sample reports the requested target and zero confidence, **not the user's gaze**.
4. Once ready, the app may **highlight** a nearby control. Use a separate explicit confirmation to activate. If the camera loses the face, pass an empty slice immediately; clear highlights, latched actions and dwell timers when no fresh point is available. Never replay the last point.
5. Recalibrate after display, camera, operator or coordinate-system changes. A brief blink pauses tracking. A long gap in visible input resets calibration. The current implementation assumes both eyes are visible; do not claim it works equally well for all users.

## Design

The estimator follows the landmark-to-screen calibration approach of [NativeSensors/EyeGestures V4](https://github.com/NativeSensors/EyeGestures/tree/fd17b01d89395a7e1d4cf8356cff6e503f3b3e6c/engine/src). The implementation uses eye-local iris coordinates and head center. A bounded window summarizes each acknowledged target. A single regularized linear fit solves both screen axes. No per-video-frame regression or video-frame FIFO is needed here.

A time-based low-pass filter suppresses jitter at rest and speeds up during larger gaze movements. A conservative quality signal combines eye geometry, agreement and held-out calibration error. **It is not a probability of an intended click.** Target size, user fatigue and camera position still matter. Loss of tracking, stale frames, invalid geometry, off-screen predictions and large pose changes suppress output.

The numerical cutoffs and calibration protocol are prototype defaults, not clinical measurements. Before enabling independent-use claims, the owner should qualify actual target selection and false activations with intended users, including glasses, head movement, lighting changes and different eye/switch control abilities. No such qualification is implied by source availability.

## macOS UI and packaging

The primary display uses global logical **points**, not Retina framebuffer pixels. The desktop backend draws the calibration cross in nonactivating, mouse-transparent AppKit panels. The UI does not transform the marker through its own zoom factor. The same desktop backend maps the estimated gaze to accessibility targets.

When the user has approved building and testing, first qualify the executable from Terminal with the native MediaPipe library available. A source template is provided at `packaging/macos/Info.plist` for a later `Oculus.app` bundle. Place it at `Oculus.app/Contents/Info.plist` and the matching built executable at `Oculus.app/Contents/MacOS/oculus`. The chosen native runtime/model must be packaged or configured as documented in [vision.md](vision.md); the plist alone cannot install dependencies. Set the release version and adopt a stable bundle identifier before signing real distributions. This template uses `dev.oculusassist.desktop` and describes camera use; Hex requests microphone access separately. Sign the final bundle and qualify TCC permissions against that exact bundle identity, not an older copy. Camera and Accessibility permission remain user-controlled in System Settings → Privacy & Security. A Terminal-launched binary may be attributed to its launching host instead of the future bundle.

The app provides a camera Start/Pause control, gaze and voice availability, optional future-launch camera consent, deliberate command/dictation controls, a dwell opt-in, accessible labels and adjustable UI size. During an active camera session or after explicitly arming voice-only shortcuts (which leaves the microphone off), four discrete OS-registered shortcuts (Ctrl+Shift+Space / R / D / P) support switch selection, command, dictation and emergency pause without focusing the UI. No broad keyboard monitor is installed. If registration conflicts, the GUI reports the failure; rely on another available input method until resolved. The control panel floats above other windows by default; move it aside rather than minimizing during an active session. A long gap in UI updates pauses the session on return. Quitting or pausing releases registrations and stops camera/voice work. No macOS runtime or packaged application has yet been qualified.

