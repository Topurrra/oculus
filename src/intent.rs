// SPDX-License-Identifier: GPL-3.0-only
//! An utterance is either dictation or a deliberate, exact command. Not both.
#[derive(Clone, Copy, Debug)]
pub enum Intent {
    Select,
    Focus,
    Scroll(i32),
    Pause,
    Cancel,
}

pub fn parse_command(raw: &str) -> Option<Intent> {
    let normalized: String = raw
        .trim()
        .trim_end_matches(|c| matches!(c, '.' | '!' | '?'))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    match normalized.as_str() {
        "select" | "click" => Some(Intent::Select),
        "focus" => Some(Intent::Focus),
        "scroll up" => Some(Intent::Scroll(1)),
        "scroll down" => Some(Intent::Scroll(-1)),
        "pause" | "pause oculus" => Some(Intent::Pause),
        "cancel" => Some(Intent::Cancel),
        _ => None,
    }
}
