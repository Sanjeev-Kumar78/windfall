//! Live check of Background-mode shortcuts against a real window that is NOT in
//! front. Needs the test form running (see docs/03-EDGE-CASES.md row 38):
//!   powershell -File form.ps1 -Log <path>;  set WF_SHORTCUT_LOG=<path>
//!   cargo test -p windfall-win --test background_shortcut -- --ignored
#![cfg(windows)]

use windfall_core::command::parse_combo;
use windfall_win::{background, clipboard};
use windows::core::w;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetForegroundWindow};

#[test]
#[ignore]
fn shortcuts_reach_a_background_window() {
    let log = std::env::var("WF_SHORTCUT_LOG").expect("WF_SHORTCUT_LOG");
    let h = unsafe { FindWindowW(None, w!("WF-shortcut-test")) }.expect("test form is not running");
    let front = unsafe { GetForegroundWindow() };
    assert_ne!(front, h, "the test form must not be in front");
    let keys = |s: &str| parse_combo(s).unwrap();

    let r = background::press(h, &keys("ctrl+s")).unwrap();
    println!("ctrl+s -> {r}");
    assert!(r.contains("Save"), "{r}");

    let e = background::press(h, &keys("ctrl+d")).unwrap_err().to_string();
    println!("ctrl+d -> {e}");
    assert!(e.contains("Delete everything"), "{e}");

    let r = background::press(h, &keys("ctrl+k")).unwrap();
    println!("ctrl+k -> {r}");

    let saved = clipboard::get_text();
    let a = background::press(h, &keys("ctrl+a")).unwrap();
    let c = background::press(h, &keys("ctrl+c")).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(200));
    let copied = clipboard::get_text();
    if let Some(s) = saved {
        let _ = clipboard::set_text(&s);
    }
    println!("ctrl+a -> {a}; ctrl+c -> {c}; clipboard {copied:?}");
    assert_eq!(copied.as_deref(), Some("hello background"));

    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(unsafe { GetForegroundWindow() }, front, "focus moved");
    let got = std::fs::read_to_string(&log).unwrap_or_default();
    println!("form log: {got:?}");
    assert!(got.contains("menu:save"));
    assert!(got.contains("key:ctrl+k"));
    assert!(!got.contains("menu:delete"));
    assert!(!got.contains("activated"));
}
