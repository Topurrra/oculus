# Camera and iris tracking

**Supported source paths:** Apple Silicon macOS (AVFoundation) and Windows x64 (Media Foundation). No camera, Python interpreter, model or runtime binary is bundled. Nothing downloads when you launch the app. No webcam was available for qualification on the development PC; physical accuracy and latency are not established.

## Apple Silicon Mac: first setup

Use your own Mac, not a managed device where local software or camera access is disallowed. These are **owner-run** commands. On a fresh checkout, from the project directory, this downloads just the pinned model and the official runtime wheel, verifies both, then extracts **one** dynamic library. It does not install Python, pip, a service or anything in PATH.

~~~sh
(
  set -eu
  test "$(uname -sm)" = "Darwin arm64" || { echo "Apple Silicon macOS only"; exit 1; }
  dest="$PWD/assets/local/vision-macos-arm64"
  test ! -e "$dest" || { echo "Already exists: $dest (nothing changed)"; exit 1; }
  mkdir -p "$PWD/assets/local"
  stage=$(mktemp -d "$PWD/assets/local/.vision.XXXXXX")
  trap 'rm -f "$stage/model.task" "$stage/runtime.whl" "$stage/libmediapipe.dylib" "$stage/face_landmarker.task"; rmdir "$stage" 2>/dev/null || true' EXIT
  curl --fail --location --proto '=https' --proto-redir '=https' -o "$stage/model.task" \
    'https://storage.googleapis.com/mediapipe-models/face_landmarker/face_landmarker/float16/1/face_landmarker.task'
  curl --fail --location --proto '=https' --proto-redir '=https' -o "$stage/runtime.whl" \
    'https://files.pythonhosted.org/packages/aa/c2/439e948d2a9a542498aee5d8fa3fb91ac6f4478be5d502f0c78ca3fb2333/mediapipe-0.10.35-py3-none-macosx_11_0_arm64.whl'
  (cd "$stage" && printf '%s\n' \
    '64184e229b263107bc2b804c6625db1341ff2bb731874b0bcc2fe6544e0bc9ff  model.task' \
    '3b31376f34ca3665e34b834565996464cd66c9c91316e914fa7f149c891ce7ac  runtime.whl' | shasum -a 256 -c -)
  unzip -p "$stage/runtime.whl" 'mediapipe/tasks/c/libmediapipe.dylib' > "$stage/libmediapipe.dylib"
  test -s "$stage/libmediapipe.dylib"
  mv "$stage/model.task" "$stage/face_landmarker.task"
  rm -f "$stage/runtime.whl"
  mv "$stage" "$dest"
)
export MEDIAPIPE_LIB="$PWD/assets/local/vision-macos-arm64/libmediapipe.dylib"
export OCULUS_MODEL="$PWD/assets/local/vision-macos-arm64/face_landmarker.task"
~~~

When you decide to build, run the app from that **same shell** (see [README](../README.md)). Choose **Start camera**. macOS should ask for camera access; allow only the app or launching host you trust. If it is denied: System Settings → Privacy & Security → Camera, then relaunch. A future packaged GUI must supply an Info.plist with NSCameraUsageDescription; a sandboxed app also needs the appropriate camera entitlement. No camera permission or Accessibility permission is needed merely to read or build the source.

## Windows x64: first setup

From the checkout, use [the optional PowerShell setup command](../tools/get-vision-assets.ps1) yourself:

~~~powershell
.\tools\get-vision-assets.ps1
$env:MEDIAPIPE_LIB = (Resolve-Path '.\assets\local\vision-win-x64\libmediapipe.dll').Path
$env:OCULUS_MODEL = (Resolve-Path '.\assets\local\vision-win-x64\face_landmarker.task').Path
~~~

Use the same terminal to start the app. It requests camera index 0 unless you choose another. If it cannot open a camera, check the device, other apps using it, and Windows Settings → Privacy & security → Camera → **Let desktop apps access your camera**. Without a webcam, gaze is unavailable. Installing model files does not simulate a camera.

## What happens to a frame?

1. **Start** validates local paths; loading a model or negotiating a camera happens on worker threads. Stop is always available. On the Mac, it waits for camera permission before opening the device.
2. The camera requests a decodable format near **640 × 480, 30 fps** and refuses resolutions above 1080p equivalent. This is a request, not a guaranteed delivered frame rate. The camera thread continuously drains the driver into one replaceable slot. Only the most recent available frame is decoded for inference.
3. The native MediaPipe Face Landmarker runs on CPU in video mode, using strictly increasing timestamps. Two faces are requested so the app can refuse ambiguous scenes. Exactly one detected face with all **478** finite points, including the eyes and irises, is required. Otherwise the pipeline emits an empty frame; it never invents points or switches to guessing a cursor position.
4. A second replaceable slot holds the result for the UI. Samples older than **250 ms** since receipt on the host are discarded, not replayed when the app catches up. This measures software freshness, **not** optical sensor or driver latency. No photo, calibration frame, face template, or video stream is written or sent by this module.
5. **Stop** clears pending data and prevents further output immediately. A camera read already inside an OS driver may take longer to return. While it is returning, another instance cannot open the device; quitting the application releases the process. No background service, scheduled task, or listener is installed.

This returns face geometry, **not** a screen position or diagnostic measurement. Glasses, lighting, head pose and camera position can cause error or complete loss. Always calibrate and retain an independent pause/input method.

## Reproducibility and notices

| Component | Pinned origin |
| --- | --- |
| Webcam | [nokhwa 0.10.11](https://docs.rs/crate/nokhwa/0.10.11): only native input and color decoding |
| Rust bridge | [mediapipe 0.1.0](https://docs.rs/mediapipe/0.1.0/mediapipe/), default download feature **off** |
| Native runtime | [Google MediaPipe 0.10.35 on PyPI](https://pypi.org/project/mediapipe/0.10.35/#files), published platform-specific wheel; use only the matching architecture |
| Model | [Google Face Landmarker](https://ai.google.dev/edge/mediapipe/solutions/vision/face_landmarker), float16/v1; 3,758,596 bytes, SHA-256 64184e229b263107bc2b804c6625db1341ff2bb731874b0bcc2fe6544e0bc9ff |

Runtime wheel SHA-256 (not the hash of the extracted library): macOS arm64 **3b31376f34ca3665e34b834565996464cd66c9c91316e914fa7f149c891ce7ac**, Windows amd64 **b08f001cf3c3cd0d88d9ed68f3368dc8a4913f568281a93117f083115aa672ba**. The pinned wheel's relevant file is mediapipe/tasks/c/libmediapipe.dylib or libmediapipe.dll. Do not substitute an arbitrary DLL or dylib: loading native code gives it the privileges of this application. Model/runtime archives and libraries are not redistributed as part of this source. Review upstream terms/notices separately if packaging them. Intel Mac and Windows ARM64 are not qualified by these instructions.

Builds may need the normal Rust dependency registry on first use. That is separate from runtime operation: webcam inference does not require a network connection. Do not disable macOS security settings to force an unverified native library to load.
