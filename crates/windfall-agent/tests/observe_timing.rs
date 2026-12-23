//! Where observation time goes on this PC (opt-in):
//!   cargo test --release -p windfall-agent --test observe_timing -- --ignored --nocapture
#![cfg(windows)]
use std::time::Instant;
use windfall_agent::observe::{encode, target_window};
use windfall_core::Mapping;
use windfall_win::{capture, uia};

#[test]
#[ignore]
fn stage_timings() {
    let m = capture::monitors()[0];
    let ms = |t: Instant| t.elapsed().as_secs_f64() * 1000.0;
    for run in 1..=3 {
        let t = Instant::now();
        let frame = capture::capture(m.rect).unwrap();
        let cap = ms(t);
        let t = Instant::now();
        let hash = frame.hash();
        let h = ms(t);
        let map = Mapping::fit(m.rect, 1280);
        let t = Instant::now();
        let img = encode(&frame, &map, 70).unwrap();
        let enc = ms(t);
        let target = target_window();
        let t = Instant::now();
        let n = target.as_ref().map(|w| uia::snapshot(w.hwnd, 120).map(|e| e.len()).unwrap_or(0)).unwrap_or(0);
        let ui = ms(t);
        println!(
            "run {run}: capture {cap:.0} ms · hash {h:.1} ms · scale+jpeg {enc:.0} ms ({} KB) · UIA {ui:.0} ms ({n} elements, {}) · hash {hash:x}",
            img.jpeg.len() / 1024,
            target.map(|w| w.exe).unwrap_or_default()
        );
    }
}
