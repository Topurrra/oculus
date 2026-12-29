# Desktop control

Oculus previews a named, accessible control under your gaze. Looking is not clicking. Confirm in the app or give an explicit voice command. The high-contrast outline does not take focus. We never move the mouse or type into whatever window happens to be active.

| | Windows | macOS |
|---|---|---|
| Native interface | Microsoft UI Automation (UIA) | Apple Accessibility (AX) |
| Screen | Primary display, physical pixels | Primary display, global points, top-left origin, including Retina |
| Select | Invoke, toggle or select the exact control | Press the exact control if it offers AXPress |
| Focus | Focus a keyboard-focusable control | Focus a control exposing writable AXFocused |
| Scroll | One step on a vertically scrollable ancestor | Available page action or vertical scrollbar step |
| Dictation | Normal editable UIA field: empty, or a single caret at the end. Existing content is preserved. | Replace selection / insert at caret in a focused field supporting AXSelectedText. |
| Unsupported | No blind click, wheel emulation, clipboard or global keystroke fallback | Same |

## Before use

- **Windows:** run as a normal user. Focus the app you want to control. Use an accessible control on the main display. Oculus does not elevate, unlock Windows or operate the UAC desktop.
- **Mac:** allow the actual Oculus app or launcher under **System Settings → Privacy & Security → Accessibility**. Camera and microphone permissions are separate. Desktop targeting does not require Screen Recording or Input Monitoring. Moving an unsigned or re-built app can require you to grant permission again. Use a normal unlocked session, not a login screen. 
- Keep camera tracking valid. A changed foreground window, a moved control, a password field or a stale target should require you to look again. Switches live at the app level. No desktop APIs start a camera, microphone, or background listener.
- Some browser, editor, game and custom drawing surfaces expose no usable accessible element. “Unsupported” is intentional. This prototype does not claim coverage of all apps, monitor arrangements or disability needs. It does not run on a locked-down work computer without the owner's permission.

## Implementation notes

UIA semantic identity uses the provider's runtime ID, PID, foreground window and control type. AX compares retained element and window identities with a fresh hit test. Both also compare bounds and use targeted actions instead of hardware-style input. The OS and app do not expose an atomic “if still focused, act” operation: rechecking limits but cannot eliminate every race with an external application. Noncooperative providers can be slow even with request timeouts. No accessibility tree or dictated text is logged by these modules.

The Windows edit path does not emulate typing or modify arbitrary selections; it refuses to overwrite an existing value unless appending at the end is safe. macOS uses AXSelectedText only, never reads the field content, and will not attempt a paste if the app refuses. The macOS calibration square is centered in the same display coordinates used by hit testing.

**Verification:** implementation only; not compiled, benchmarked or exercised on real hardware in this change. Validate focus switching, disappearing elements, password controls, calibration geometry and accessible-field insertion before enabling routine use.

References: [Microsoft UI Automation](https://learn.microsoft.com/windows/win32/winauto/entry-uiauto-win32), [Apple AXUIElement](https://developer.apple.com/documentation/applicationservices/axuielement_h).
