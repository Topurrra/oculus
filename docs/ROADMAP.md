# Roadmap

**First goal:** let someone select a normal desktop button without a mouse, know what will happen, and stop it instantly. A fast cursor is not useful if it frequently picks the wrong control.

| Stage | Deliverable | What lets us move on |
| --- | --- | --- |
| 0 · Source prototype | Native webcam landmarks, calibrated gaze, explicit selection, local speech through Hex, native desktop accessibility actions. | **Next:** owner authorizes first build and sanity check. Source is not proof of working hardware. |
| 1 · One reliable action | Webcam setup, clear calibration feedback, highlight-only practice, switch confirmation, cancel on loss or target change. | Complete a real button-selection task on the owner’s Apple Silicon Mac first; then repeat on a Windows x64 PC with a camera; show failures, false activations, and stop behavior. |
| 2 · Useful day-to-day input | Qualify dictation, focus, scrolling, optional dwell, and recovery after the app or camera changes. | A person can finish a short real workflow and return to their usual input without assistance. |
| 3 · Different bodies and setups | Co-design adjustable target sizes, rest breaks, switch mappings, and calibration alternatives with assistive-tech users. | Publish outcomes by setup, including users the prototype did not work for. |
| 4 · Shareable release | Reproducible build, asset provenance, dependency notices, accessible onboarding, uninstall instructions. | Publish a license inventory and measured results from qualified devices. No claims about platforms not tried. |

**Optimization order:** measure capture → landmarks, landmarks → highlight, and confirmation → action separately. Fix the largest delay first. Track false activations, CPU and memory alongside latency. Never trade away an explicit safety check for a better frame-rate number.

**Not in scope today:** unattended remote operation, bypassing restrictions on managed laptops, claiming clinical benefits, or promising that every Windows control is accessible. Both macOS and Windows need their own device and permission checks. Linux is outside the initial target.
