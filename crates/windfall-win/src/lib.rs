//! Windows backends for Windfall. Every module needs Windows; on other systems
//! this crate is empty so the workspace still type-checks.

#![cfg(windows)]
#![allow(clippy::missing_safety_doc, non_upper_case_globals)]

pub mod attach;
pub mod background;
pub mod capture;
pub mod clipboard;
pub mod credentials;
pub mod desktop;
pub mod dialog;
pub mod dpi;
pub mod gui_lock;
pub mod hooks;
pub mod hotkey;
pub mod input;
pub mod keys;
pub mod launch;
pub mod ocr;
pub mod overlay;
pub mod shortcut;
pub mod speech;
pub mod uia;
pub mod volume;
pub mod winlist;

pub use capture::{monitors, Frame, Monitor};
pub use hooks::{Hooks, UserSignal};
pub use winlist::WindowInfo;

/// Wide, NUL-terminated string for Win32.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}
