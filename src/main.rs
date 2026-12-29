// SPDX-License-Identifier: GPL-3.0-only
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(any(windows, target_os = "macos"))]
mod app;
#[cfg(any(windows, target_os = "macos"))]
mod desktop;
#[cfg(any(windows, target_os = "macos"))]
mod gaze;
#[cfg(any(windows, target_os = "macos"))]
mod intent;
#[cfg(any(windows, target_os = "macos"))]
mod vision;
#[cfg(any(windows, target_os = "macos"))]
mod voice;
#[cfg(windows)]
mod window;
#[cfg(target_os = "macos")]
#[path = "mac_window.rs"]
mod window;

#[cfg(any(windows, target_os = "macos"))]
fn main() {
    if let Err(message) = window::run() {
        window::fatal(&message);
    }
}

#[cfg(not(any(windows, target_os = "macos")))]
fn main() {
    eprintln!("Oculus desktop input supports Windows and macOS.");
    std::process::exit(2);
}
