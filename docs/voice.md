# Voice input with Hex

**Optional.** Oculus can be used without Hex. To use voice, open the Hex desktop app yourself, finish its microphone setup, install a local speech model, and turn off remote dictation. Don't use another Hex shortcut or control client during an Oculus utterance. Oculus never starts Hex, installs models, changes its settings, or listens at startup.

1. Choose **Command** to speak an allowed Oculus action, or **Dictation** to enter text. The mode is fixed for that utterance. Dictation is never interpreted as a command.
2. Explicitly start voice and wait for the recording indicator. Speak, then choose **Stop**. No wake word or continuous listening. **Cancel** discards the pending result in Oculus.
3. If Hex was busy, moved, restarted, or did not confirm the request, check the recording indicator **in Hex**. Use its own Cancel control if still active. Oculus does not guess whose recording it is.

## How the adapter connects

Oculus talks to the same authenticated, IPv4 loopback-only `/control` API as the [official Hex CLI](https://github.com/anomalyco/hex/blob/dev/docs/cli.md). It launches no executable, starts no service, and opens no listening port. This revision accepts control **protocol 6**. Unsupported replies disable that utterance rather than falling back to pasting or cloud speech.

| Platform | Discovery | Dictation |
| --- | --- | --- |
| macOS | `~/Library/Application Support/hex/local-api.json` | Uses the protocol equivalent of `dictation start --raw --print`: Hex reserves that recording's transcript for the start request. Explicit Stop finishes it with `dictation stop --print`. Results arriving from a shortcut or microphone loss before Stop are discarded. |
| Windows | `%APPDATA%\hex\local-api.json` | Requires a confirmed fresh `dictation start --raw` (not “already recording”), then `dictation stop --print`. **Raw skips rewriting; Stop's print option is what prevents a normal paste on this path.** |

The endpoint, token, and process ID are pinned for the utterance. Oculus checks the configured Hex process, capture kind and PID before sending control operations. On Windows it also checks the loopback listening socket belongs to Hex in the same desktop session. macOS requires an owner-only regular discovery file and the standard Hex.app executable. Redirected profiles, links, custom discovery paths, nonlocal routing or unknown states are not supported. No URI, shell command, executable path or model prompt comes from speech.

**Ownership limit:** Hex's Stop and Cancel commands target its current dictation; they do not take a recording ID. Even with the status checks, checking and stopping are not atomic. Do not use competing shortcuts or other clients: on Windows, another client stopping the mic first can invoke *its own* paste behavior. The stronger macOS print-only start does not make Stop or Cancel themselves ID-scoped. A timeout, sudden power loss, or forced app close can leave a capture active in Hex. Check Hex if Oculus cannot confirm.

## Privacy and limits

- Audio goes to the running Hex app and its selected **local** model. Leave remote dictation off until the utterance finishes. Oculus does not request direct microphone access, store audio/transcripts, read previous history, run shell commands from speech, or paste through Hex.
- Hex has its **own history**: its docs say printed transcripts are retained according to Hex settings. Review retention there. Switching Oculus off is not a command to turn off Hex's listener.
- The adapter cancels a recording after **90 s**, waits up to **30 s** for a stop/transcription reply, and rejects transcript text over **16 KiB**. Control errors never include transcript bodies or tokens.
- Dependencies: Rust standard library, `serde_json = "1"`, and platform system libraries. Manually verify the wiring, microphone permissions, accent accuracy and latency on your hardware. No microphone or runtime tests have been performed for this delivery.
