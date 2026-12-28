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

/// Register hotkeys; `on_press(index)` runs on the hotkey thread. Each entry
/// lists combinations in order of preference: the first one no other app has
/// taken is used. Returns what each entry got (None: all taken).
pub fn register(wanted: Vec<Vec<String>>, on_press: impl Fn(usize) + Send + 'static) -> Vec<Option<String>> {
    let n = wanted.len();
    let (tx, rx) = bounded::<Vec<Option<String>>>(1);
    std::thread::Builder::new()
        .name("windfall-hotkeys".into())
        .spawn(move || run(wanted, on_press, tx))
        .ok();
    rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap_or_else(|_| vec![None; n])
}

fn run(wanted: Vec<Vec<String>>, on_press: impl Fn(usize), tx: Sender<Vec<Option<String>>>) {
    let got = wanted
        .iter()
        .enumerate()
        .map(|(i, specs)| {
            specs
                .iter()
                .find(|s| parse(s).is_ok_and(|(m, vk)| unsafe { RegisterHotKey(None, i as i32 + 1, m, vk).is_ok() }))
                .cloned()
        })
        .collect();
    let _ = tx.send(got);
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
