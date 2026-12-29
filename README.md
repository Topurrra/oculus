# Oculus

Look at a button. Confirm it with a switch, a keyboard shortcut, or your voice. Oculus is an open-source Rust prototype for Windows x64 and Apple Silicon Macs. It offers another way to control your own computer. Looking alone does **not** click by default.

**Project status:** source prototype, not a qualified release. No build, device trial, or benchmark has been run for this handoff. It is not ready to replace someone's only input method.

## First session · Mac or Windows

1. Use a machine you are allowed to configure. The first planned camera trial is on an **Apple Silicon Mac** with its built-in camera, Rust and Xcode Command Line Tools. On Windows x64, use a webcam and the Rust MSVC toolchain (including Visual C++ build tools). This development PC has no webcam, so it cannot qualify gaze. This is not a remote-control system.
2. Follow [camera setup](docs/vision.md) for the native MediaPipe library and the Face Landmarker model. Set `MEDIAPIPE_LIB` to the absolute path of `libmediapipe.dylib` on macOS or the matching DLL on Windows, in the launching shell. Set `OCULUS_MODEL` to the model file’s absolute path at startup, following the camera guide. The app does not download either asset.
3. **Optional voice:** install [Hex](https://github.com/anomalyco/hex) separately, choose a **local** speech model, turn off remote dictation, and start its desktop app. Do not use other Hex shortcuts or control clients during an Oculus utterance. If recording state is unclear, cancel it in Hex itself. See [voice setup and privacy](docs/voice.md). Camera and switch use do not need Hex.
4. When you choose to build and run the prototype, open a terminal in this folder and run `cargo run --release`. Start with your normal input method within reach. The first launch is paused. An optional separate **Open camera on future launches** preference is off by default; enabling it permits later launches to resume after setup. Pause clears that preference. The app never starts listening to speech on launch.
5. Start the camera and follow the calibration targets. Look steadily at each one and explicitly confirm it. Nine points fit the mapping; three different points check it. If the check fails, recalibrate rather than enabling actions.

**Mac permissions:** In System Settings > Privacy & Security, allow Camera for the launching host or app. Desktop actions need Accessibility permission for the same host. Optional speech uses the microphone permission of Hex. Screen Recording is not needed for these desktop actions. Use the main display. Oculus targets accessible controls in the foreground app, not screenshots or raw clicks.

## Controls

Gaze and voice preferences start **on**; turn either off in settings. That does **not** grant camera access or start listening. The first camera session requires explicit Start and OS permission, voice requires deliberate recording, and automatic dwell selection starts off. Dwell applies only to calibrated targets, not calibration itself.

**Mac:** the panel has controls for Start, Pause, Confirm, Command and Dictation. When global shortcuts are armed, use **Control + Shift** plus the key below. This leaves VoiceOver’s Control + Option modifier alone. If another app owns a shortcut, use the panel or resolve the conflict before relying on it.

**Windows:** enable global shortcuts in the app first, then use **Ctrl + Alt** plus the key below. A switch mapped to the confirmation shortcut can use the same path.

| Key (with the platform modifier) | Action |
| --- | --- |
| Space | Confirm a calibration point, or activate the highlighted control. |
| R | Start or finish a voice command. Say `select`, `focus`, or `scroll down` rather than a sentence. |
| D | Start or finish text dictation. This is a separate mode so a spoken command is not typed as text. |
| P | Pause. Keep an independent keyboard, mouse, or switch available during early trials. |

Dwell selection is optional. The countdown is meant to give you time to look away. Some apps do not expose accessible controls. Oculus should decline those actions rather than click a guessed location. Password fields, protected desktops, and system sign-in screens are not intended targets.

## How it works

```text
Webcam → face landmarks → calibrated gaze → candidate accessible control
                                               ↓
                     switch / voice / optional dwell confirms
                                               ↓
                             recheck target → perform action
```

Gaze uses **where** you look; the confirmation chooses **when** to act. Voice is optional, and command speech is separate from text dictation. Start dictation while looking at the intended focused field. The prototype requires a fresh match to that same target when the words return; losing or changing the target may cancel the utterance. Before the focused-control route is qualified, do not assume it is a general voice-only keyboard. The Rust app uses native libraries; no Python interpreter is required at runtime. Oculus is designed to process camera data locally, without saving frames or calibration profiles. Hex is a separate app and may retain dictation in its own history.

## Help shape it

If an action is hard to perform, tell us **which task you wanted, which input you prefer, and what got in your way**. A short description is enough. No diagnosis, camera recording, or transcript is needed. We especially want feedback from people who use switches, cannot hold a steady gaze, have variable speech, or tire during calibration.

[Gaze calibration](docs/gaze.md) · [Desktop controls](docs/desktop.md) · [Roadmap](docs/ROADMAP.md) · [What still needs checking](docs/validation-plan.md) · [Third-party credits](THIRD_PARTY.md)

Oculus is a working name. The project source is [GPL-3.0-only](LICENSE).
