//! Presses a real "Attach" button in the window named by WINDFALL_TEST_WINDOW
//! and gives it WINDFALL_TEST_FILE through the file picker that opens.

#![cfg(windows)]
use std::time::{Duration, Instant};
use windfall_win::{attach, uia, winlist};

#[test]
#[ignore = "needs a window with an Attach button"]
fn attaches_through_a_real_picker() {
    let (title, file) = (std::env::var("WINDFALL_TEST_WINDOW").unwrap(), std::env::var("WINDFALL_TEST_FILE").unwrap());
    let t = Instant::now();
    let w = loop {
        if let Some(w) = winlist::app_windows().into_iter().find(|w| w.title.contains(&title)) {
            break w;
        }
        assert!(t.elapsed() < Duration::from_secs(15), "window not found");
        std::thread::sleep(Duration::from_millis(100));
    };
    let id = loop {
        let els = uia::snapshot(w.hwnd, 200).unwrap();
        if let Some(e) = els.iter().find(|e| e.role == "btn" && e.name.contains("Attach")) {
            break e.id;
        }
        assert!(t.elapsed() < Duration::from_secs(20), "no Attach button: {:?}", els.iter().map(|e| format!("{} {}", e.role, e.name)).collect::<Vec<_>>());
        std::thread::sleep(Duration::from_millis(200));
    };
    uia::act(id, uia::Action::Press, "").unwrap();
    let t = Instant::now();
    println!("{} in {} ms", attach::attach(&file, &w).unwrap(), t.elapsed().as_millis());
    let name = std::path::Path::new(&file).file_name().unwrap().to_string_lossy().to_string();
    let t = Instant::now();
    loop {
        let els = uia::snapshot(w.hwnd, 200).unwrap();
        if els.iter().any(|e| e.name.contains(&name) || e.value.as_deref().is_some_and(|v| v.contains(&name))) || winlist::info_of(w.hwnd).is_some_and(|w| w.title.contains(&name)) {
            break;
        }
        assert!(t.elapsed() < Duration::from_secs(4), "the app does not show the file");
        std::thread::sleep(Duration::from_millis(100));
    }
}
