//! Drive mode: real input through SendInput. Every record carries our tag in
//! `dwExtraInfo` so the hooks can tell it from the user's own input.

use crate::capture::virtual_screen;
use crate::hooks;
use crate::keys::vk;
use anyhow::{bail, Result};
use parking_lot::Mutex;
use std::thread::sleep;
use std::time::Duration;
use windfall_core::command::{Button, ScrollDir};
use windfall_core::geometry::normalize_virtual;
use windfall_core::Key;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, WHEEL_DELTA};

/// "WNDF" — marks our injected events.
pub const EVENT_TAG: usize = 0x574E_4446;

/// Keys and buttons the agent holds, released on stop, takeover, error and exit.
static HELD: Mutex<Vec<Held>> = Mutex::new(Vec::new());

#[derive(Debug, Clone, PartialEq)]
enum Held {
    Key(String),
    Button(Button),
}

fn check_stop() -> Result<()> {
    if hooks::stop_requested() {
        bail!("stopped by the user (Esc twice)");
    }
    if hooks::takeover() {
        bail!("paused: you moved the mouse or typed");
    }
    Ok(())
}

/// Send input records bypassing stop checks (used strictly for releasing held
/// keys/buttons so emergency stop or takeover never leaves input stuck down).
fn send_release_raw(inputs: &[INPUT]) {
    if inputs.is_empty() {
        return;
    }
    let n = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) };
    if n as usize != inputs.len() {
        tracing::warn!("release SendInput sent {n}/{} events", inputs.len());
    }
}

fn send_count(inputs: &[INPUT]) -> Result<usize> {
    check_stop()?;
    let n = unsafe { SendInput(inputs, std::mem::size_of::<INPUT>() as i32) } as usize;
    if n != inputs.len() {
        return Ok(n);
    }
    Ok(n)
}

fn send(inputs: &[INPUT]) -> Result<()> {
    let n = send_count(inputs)?;
    if n != inputs.len() {
        // UIPI (elevated target) or the secure desktop blocked it.
        release_all();
        bail!("Windows blocked the input (the window may run as administrator)");
    }
    Ok(())
}

fn scan_code(v: VIRTUAL_KEY) -> u16 {
    if v.0 == 0 {
        return 0;
    }
    unsafe { MapVirtualKeyW(v.0 as u32, MAPVK_VK_TO_VSC) as u16 }
}

fn key_input(vk: VIRTUAL_KEY, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: EVENT_TAG },
        },
    }
}

fn mouse_input(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: EVENT_TAG },
        },
    }
}

pub fn cursor() -> (i32, i32) {
    let mut p = Default::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

pub fn move_to(x: i32, y: i32) -> Result<()> {
    let (nx, ny) = normalize_virtual(x, y, virtual_screen());
    send(&[mouse_input(nx, ny, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK)])?;
    hooks::note_agent_pointer(x, y);
    Ok(())
}

fn button_flags(b: Button) -> (MOUSE_EVENT_FLAGS, MOUSE_EVENT_FLAGS) {
    match b {
        Button::Left => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
        Button::Right => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        Button::Middle => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
    }
}

pub fn click(x: i32, y: i32, button: Button, count: u8) -> Result<()> {
    move_to(x, y)?;
    sleep(Duration::from_millis(8));
    let (down, up) = button_flags(button);
    for i in 0..count.max(1) {
        let pair = [mouse_input(0, 0, 0, down), mouse_input(0, 0, 0, up)];
        let n = send_count(&pair)?;
        if n != pair.len() {
            if n == 1 {
                send_release_raw(&[mouse_input(0, 0, 0, up)]);
            }
            release_all();
            bail!("Windows blocked the input (the window may run as administrator)");
        }
        if i + 1 < count {
            sleep(Duration::from_millis(60));
        }
    }
    Ok(())
}

pub fn drag(x1: i32, y1: i32, x2: i32, y2: i32) -> Result<()> {
    move_to(x1, y1)?;
    sleep(Duration::from_millis(12));
    struct DragGuard {
        active: bool,
    }
    impl Drop for DragGuard {
        fn drop(&mut self) {
            if self.active {
                // Always bypass check_stop() so Esc Esc / takeover cannot stick the button.
                send_release_raw(&[mouse_input(0, 0, 0, MOUSEEVENTF_LEFTUP)]);
                HELD.lock().retain(|h| *h != Held::Button(Button::Left));
            }
        }
    }
    let mut guard = DragGuard { active: false };
    HELD.lock().push(Held::Button(Button::Left));
    guard.active = true;
    if let Err(e) = send(&[mouse_input(0, 0, 0, MOUSEEVENTF_LEFTDOWN)]) {
        // Nothing was pressed if check_stop() failed before SendInput.
        guard.active = false;
        HELD.lock().retain(|h| *h != Held::Button(Button::Left));
        return Err(e);
    }
    // Drawing apps sample the pointer: a 25 ms stroke arrives as one point.
    let steps = ((x2 - x1).abs().max((y2 - y1).abs()) / 40).clamp(8, 24);
    let result = (|| {
        sleep(Duration::from_millis(30));
        for i in 1..=steps {
            let x = x1 + (x2 - x1) * i / steps;
            let y = y1 + (y2 - y1) * i / steps;
            move_to(x, y)?;
            sleep(Duration::from_millis(8));
        }
        // Let the app see the end point before the button goes up.
        sleep(Duration::from_millis(40));
        Ok(())
    })();
    drop(guard);
    result
}

pub fn scroll(x: i32, y: i32, dir: ScrollDir, notches: u8) -> Result<()> {
    move_to(x, y)?;
    // Give Windows a beat to route wheel events to the window under the moved pointer.
    sleep(Duration::from_millis(12));
    let delta = WHEEL_DELTA as i32 * notches as i32;
    let (flags, amount) = match dir {
        ScrollDir::Up => (MOUSEEVENTF_WHEEL, delta),
        ScrollDir::Down => (MOUSEEVENTF_WHEEL, -delta),
        ScrollDir::Right => (MOUSEEVENTF_HWHEEL, delta),
        ScrollDir::Left => (MOUSEEVENTF_HWHEEL, -delta),
    };
    send(&[mouse_input(0, 0, amount, flags)])
}

fn key_down_up_with_shift(name: &str, down: bool, emit_shift: bool) -> Result<Vec<INPUT>> {
    let Some((v, ext, shift)) = vk(name) else {
        bail!("unknown key {name:?}");
    };
    let mut flags = if down { KEYBD_EVENT_FLAGS(0) } else { KEYEVENTF_KEYUP };
    if ext {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    let scan = scan_code(v);
    let shift_scan = scan_code(VK_SHIFT);
    let mut out = Vec::new();
    if shift && emit_shift && down {
        out.push(key_input(VK_SHIFT, shift_scan, KEYBD_EVENT_FLAGS(0)));
    }
    out.push(key_input(v, scan, flags));
    if shift && emit_shift && !down {
        out.push(key_input(VK_SHIFT, shift_scan, KEYEVENTF_KEYUP));
    }
    Ok(out)
}

fn key_down_up(name: &str, down: bool) -> Result<Vec<INPUT>> {
    key_down_up_with_shift(name, down, true)
}

/// Press a combination: modifiers down in order, key, release in reverse.
pub fn press(keys: &[Key]) -> Result<()> {
    let shift_present = keys.iter().any(|k| k.as_str() == "shift")
        || HELD.lock().iter().any(|h| matches!(h, Held::Key(k) if k == "shift"));
    let mut downs = Vec::new();
    let mut ups = Vec::new();
    for k in keys {
        downs.extend(key_down_up_with_shift(k.as_str(), true, !shift_present)?);
    }
    for k in keys.iter().rev() {
        ups.extend(key_down_up_with_shift(k.as_str(), false, !shift_present)?);
    }
    let sent = match send_count(&downs) {
        Ok(n) => n,
        Err(e) => {
            // Never release the user's physically held keys when check_stop() aborted before sending.
            return Err(e);
        }
    };
    if sent == 0 {
        release_all();
        bail!("Windows blocked the input (the window may run as administrator)");
    }
    sleep(Duration::from_millis(15));
    // Release only when inputs were actually sent (bypassing stop checks).
    send_release_raw(&ups);
    if sent != downs.len() {
        release_all();
        bail!("Windows blocked the input (the window may run as administrator)");
    }
    Ok(())
}

pub fn hold(key: &Key) -> Result<()> {
    let ins = key_down_up(key.as_str(), true)?;
    HELD.lock().push(Held::Key(key.as_str().to_string()));
    match send_count(&ins) {
        Ok(n) if n == ins.len() => Ok(()),
        Ok(n) => {
            if n > 0 {
                let ups = key_down_up(key.as_str(), false).unwrap_or_default();
                send_release_raw(&ups);
            }
            HELD.lock().retain(|h| *h != Held::Key(key.as_str().to_string()));
            release_all();
            bail!("Windows blocked the input (the window may run as administrator)");
        }
        Err(e) => {
            HELD.lock().retain(|h| *h != Held::Key(key.as_str().to_string()));
            Err(e)
        }
    }
}

pub fn release(key: &Key) -> Result<()> {
    HELD.lock().retain(|h| *h != Held::Key(key.as_str().to_string()));
    let ups = key_down_up(key.as_str(), false)?;
    send_release_raw(&ups);
    Ok(())
}

/// Let go of everything the agent holds. Safe to call any time.
pub fn release_all() -> Vec<String> {
    let held: Vec<Held> = std::mem::take(&mut *HELD.lock());
    let mut names = Vec::new();
    for h in held.into_iter().rev() {
        let ups = match &h {
            Held::Key(k) => key_down_up(k, false).unwrap_or_default(),
            Held::Button(b) => vec![mouse_input(0, 0, 0, button_flags(*b).1)],
        };
        send_release_raw(&ups);
        names.push(match h {
            Held::Key(k) => k,
            Held::Button(b) => format!("mouse {}", b.as_str()),
        });
    }
    names
}

pub fn held_keys() -> Vec<Key> {
    HELD.lock()
        .iter()
        .filter_map(|h| match h {
            Held::Key(k) => Key::parse(k),
            _ => None,
        })
        .collect()
}

/// Type text layout-independently with KEYEVENTF_UNICODE. Newlines and tabs
/// become Enter and Tab key presses.
pub fn type_text(text: &str) -> Result<()> {
    type_with(text, false)
}

/// As real key presses where the keyboard layout has the character, for apps
/// that ignore text packets (Blender reads key codes only).
pub fn type_keys(text: &str) -> Result<()> {
    type_with(text, true)
}

/// The key, and whether it needs shift, for a character on the layout of the
/// app in front. None for characters that need more than shift.
fn key_for(ch: char) -> Option<(VIRTUAL_KEY, u16, bool)> {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    let unit = u16::try_from(ch as u32).ok()?;
    unsafe {
        let layout = GetKeyboardLayout(GetWindowThreadProcessId(GetForegroundWindow(), None));
        let r = VkKeyScanExW(unit, layout);
        let (v, shift) = ((r as u16 & 0xff) as u32, (r as u16) >> 8);
        (r != -1 && shift <= 1).then(|| (VIRTUAL_KEY(v as u16), MapVirtualKeyExW(v, MAPVK_VK_TO_VSC, Some(layout)) as u16, shift == 1))
    }
}

fn type_with(text: &str, keys: bool) -> Result<()> {
    let mut batch: Vec<INPUT> = Vec::with_capacity(64);
    let flush = |b: &mut Vec<INPUT>| -> Result<()> {
        if !b.is_empty() {
            send(b)?;
            b.clear();
            sleep(Duration::from_millis(4));
        }
        Ok(())
    };
    for ch in text.chars() {
        match ch {
            '\r' => continue,
            '\n' | '\t' => {
                flush(&mut batch)?;
                let v = if ch == '\n' { VK_RETURN } else { VK_TAB };
                send(&[key_input(v, 0, KEYBD_EVENT_FLAGS(0)), key_input(v, 0, KEYEVENTF_KEYUP)])?;
                continue;
            }
            _ => {}
        }
        if let Some((v, scan, shift)) = keys.then(|| key_for(ch)).flatten() {
            // One send per character, so shift is never left down.
            flush(&mut batch)?;
            let mut one = vec![key_input(v, scan, KEYBD_EVENT_FLAGS(0)), key_input(v, scan, KEYEVENTF_KEYUP)];
            if shift {
                one.insert(0, key_input(VK_SHIFT, 0x2A, KEYBD_EVENT_FLAGS(0)));
                one.push(key_input(VK_SHIFT, 0x2A, KEYEVENTF_KEYUP));
            }
            send(&one)?;
            sleep(Duration::from_millis(2));
            continue;
        }
        let mut units = [0u16; 2];
        for u in ch.encode_utf16(&mut units).iter() {
            batch.push(key_input(VIRTUAL_KEY(0), *u, KEYEVENTF_UNICODE));
            batch.push(key_input(VIRTUAL_KEY(0), *u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
        }
        if batch.len() >= 64 {
            flush(&mut batch)?;
        }
    }
    flush(&mut batch)
}

/// A synthetic Alt tap: lets SetForegroundWindow succeed from a background process.
pub fn alt_tap() {
    let ins = [key_input(VK_MENU, 0, KEYBD_EVENT_FLAGS(0)), key_input(VK_MENU, 0, KEYEVENTF_KEYUP)];
    unsafe {
        SendInput(&ins, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Releases held input when dropped (panics, early returns).
pub struct ReleaseGuard;
impl Drop for ReleaseGuard {
    fn drop(&mut self) {
        release_all();
    }
}
