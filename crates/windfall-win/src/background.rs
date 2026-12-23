//! Background mode: input posted as window messages to the target app, so the
//! user's pointer and focus stay where they are. Many classic Win32 and WinForms
//! apps accept it; some (DirectX, some Chromium widgets) ignore it — then the
//! agent is told to use #N elements or ask for Drive mode.

use crate::keys::vk;
use crate::winlist;
use anyhow::{bail, Result};
use windfall_core::command::{Button, ScrollDir};
use windfall_core::Key;
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::WindowsAndMessaging::*;

fn lparam_xy(x: i32, y: i32) -> LPARAM {
    LPARAM(((y as u16 as u32) << 16 | (x as u16 as u32)) as isize)
}

fn post(h: HWND, msg: u32, w: usize, l: LPARAM) -> Result<()> {
    unsafe { PostMessageW(Some(h), msg, WPARAM(w), l)? };
    Ok(())
}

/// Post a click at a physical point; the window under it must belong to `target_pid`.
pub fn click(x: i32, y: i32, button: Button, count: u8, target_pid: u32) -> Result<()> {
    // Look through Windfall's own panel and overlay: the model never sees them.
    let Some((h, root)) = winlist::target_at(x, y) else { bail!("no window at {x},{y}") };
    if root.pid != target_pid {
        bail!("the point is over another app ({}); background mode only acts in the target app", root.exe);
    }
    let mut p = POINT { x, y };
    unsafe {
        let _ = ScreenToClient(h, &mut p);
    }
    let l = lparam_xy(p.x, p.y);
    let (down, up, mk) = match button {
        Button::Left => (WM_LBUTTONDOWN, WM_LBUTTONUP, 0x0001),
        Button::Right => (WM_RBUTTONDOWN, WM_RBUTTONUP, 0x0002),
        Button::Middle => (WM_MBUTTONDOWN, WM_MBUTTONUP, 0x0010),
    };
    post(h, WM_MOUSEMOVE, 0, l)?;
    for i in 0..count.max(1) {
        let d = if i == 1 && button == Button::Left { WM_LBUTTONDBLCLK } else { down };
        post(h, d, mk, l)?;
        post(h, up, 0, l)?;
    }
    Ok(())
}

pub fn scroll(x: i32, y: i32, dir: ScrollDir, notches: u8, target_pid: u32) -> Result<()> {
    let Some((h, r)) = winlist::target_at(x, y) else { bail!("no window at {x},{y}") };
    if r.pid != target_pid {
        bail!("the point is not over the target app");
    }
    let delta = (WHEEL_DELTA as i32 * notches as i32) as i16;
    let (msg, d) = match dir {
        ScrollDir::Up => (WM_MOUSEWHEEL, delta),
        ScrollDir::Down => (WM_MOUSEWHEEL, -delta),
        ScrollDir::Right => (WM_MOUSEHWHEEL, delta),
        ScrollDir::Left => (WM_MOUSEHWHEEL, -delta),
    };
    // Wheel messages carry screen coordinates.
    post(h, msg, ((d as u16 as usize) << 16) as usize, lparam_xy(x, y))
}

/// The window that should get keys: the target thread's focus window, only if
/// it actually belongs to `target` (never leak keys into a sibling tab/window
/// sharing the same UI thread).
fn key_window(target: HWND) -> HWND {
    unsafe {
        let tid = GetWindowThreadProcessId(target, None);
        let mut gi = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
        if GetGUIThreadInfo(tid, &mut gi).is_ok() {
            for h in [gi.hwndFocus, gi.hwndCaret, gi.hwndActive] {
                if !h.is_invalid() && (h == target || GetAncestor(h, GA_ROOT) == target) {
                    return h;
                }
            }
        }
        target
    }
}

pub fn type_text(target: HWND, text: &str) -> Result<()> {
    let h = key_window(target);
    for ch in text.chars() {
        if crate::hooks::stop_requested() {
            bail!("stopped by the user (Esc twice)");
        }
        match ch {
            '\r' => {}
            '\n' => press_on(h, &[Key("enter".into())])?,
            '\t' => press_on(h, &[Key("tab".into())])?,
            c => {
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units).iter() {
                    post(h, WM_CHAR, *u as usize, LPARAM(1))?;
                }
            }
        }
    }
    Ok(())
}

fn press_on(h: HWND, keys: &[Key]) -> Result<()> {
    for k in keys {
        if crate::hooks::stop_requested() {
            bail!("stopped by the user (Esc twice)");
        }
        let Some((v, ext, _)) = vk(k.as_str()) else { bail!("unknown key {k}") };
        let mut l = 1isize;
        if ext {
            l |= 1 << 24;
        }
        post(h, WM_KEYDOWN, v.0 as usize, LPARAM(l))?;
        post(h, WM_KEYUP, v.0 as usize, LPARAM(l | (3 << 30)))?;
    }
    Ok(())
}

/// Plain keys are posted; shortcuts with ctrl/alt/win are resolved by
/// `shortcut::press` (menu command, UI Automation, or posted with key state).
pub fn press(target: HWND, keys: &[Key]) -> Result<String> {
    let focus = key_window(target);
    if keys.iter().any(|k| k.is_modifier()) {
        return crate::shortcut::press(target, focus, keys);
    }
    press_on(focus, keys)?;
    Ok("ok".into())
}
