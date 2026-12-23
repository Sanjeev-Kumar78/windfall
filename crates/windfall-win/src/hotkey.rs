//! Global hotkeys with RegisterHotKey on a thread with its own message loop.

use anyhow::{anyhow, bail, Result};
use crossbeam_channel::{bounded, Sender};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::WindowsAndMessaging::{GetMessageW, MSG, WM_HOTKEY};

/// Parse "ctrl+alt+space" into (modifiers, vk).
pub fn parse(spec: &str) -> Result<(HOT_KEY_MODIFIERS, u32)> {
    let keys = windfall_core::command::parse_combo(spec).map_err(|e| anyhow!(e))?;
    let mut mods = MOD_NOREPEAT;
    let mut vk = None;
    for k in keys {
        match k.as_str() {
            "ctrl" => mods |= MOD_CONTROL,
            "alt" => mods |= MOD_ALT,
            "shift" => mods |= MOD_SHIFT,
            "win" => mods |= MOD_WIN,
            other => vk = crate::keys::vk(other).map(|(v, _, _)| v.0 as u32),
        }
    }
    match vk {
        Some(v) if mods != MOD_NOREPEAT => Ok((mods, v)),
        Some(_) => bail!("a global hotkey needs ctrl, alt, shift or win"),
        None => bail!("no key in {spec:?}"),
    }
}

/// Register hotkeys; `on_press(index)` runs on the hotkey thread. Returns the
/// specs that failed (already taken by another app).
pub fn register(specs: Vec<String>, on_press: impl Fn(usize) + Send + 'static) -> Vec<String> {
    let (tx, rx) = bounded::<Vec<String>>(1);
    std::thread::Builder::new()
        .name("windfall-hotkeys".into())
        .spawn(move || run(specs, on_press, tx))
        .ok();
    rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap_or_default()
}

fn run(specs: Vec<String>, on_press: impl Fn(usize), tx: Sender<Vec<String>>) {
    let mut failed = Vec::new();
    for (i, s) in specs.iter().enumerate() {
        let ok = match parse(s) {
            Ok((m, vk)) => unsafe { RegisterHotKey(None, i as i32 + 1, m, vk).is_ok() },
            Err(_) => false,
        };
        if !ok {
            failed.push(s.clone());
        }
    }
    let _ = tx.send(failed);
    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            if msg.message == WM_HOTKEY {
                let id = msg.wParam.0 as usize;
                if id >= 1 {
                    on_press(id - 1);
                }
            }
        }
    }
}
