//! Shortcuts (ctrl/alt combos) in Background mode, without bringing the app
//! to the front. Windows reads modifier state from the target thread's real
//! keyboard state, so a posted ctrl+S is usually seen as a plain S. Instead we
//! resolve the shortcut to what it means, most reliable route first:
//!
//! 1. Known meanings: alt+f4 closes the window; copy/cut/paste/undo/select-all
//!    in standard edit controls go as their edit messages.
//! 2. The window's classic menu bar: the item whose accelerator text matches
//!    ("&Save\tCtrl+S") is run with WM_COMMAND, exactly as the menu would.
//! 3. UI Automation: a control that advertises the shortcut (AcceleratorKey)
//!    is invoked.
//! 4. Last resort: the target thread's key state is set for a moment while the
//!    keys are posted. Most Win32 apps accept it; it cannot be confirmed.
//!
//! Win-key shortcuts belong to the Windows shell and need the real keyboard.
//! A route that resolves to a risky command (Delete, Send...) is refused, so
//! the planner uses `press #N`, which the safety gate can confirm.

use crate::keys::vk;
use anyhow::{bail, Result};
use windfall_core::safety::is_risky_name;
use windfall_core::Key;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyboardState, SetKeyboardState, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_MENU, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::*;

const ORDER: [&str; 4] = ["ctrl", "alt", "shift", "win"];

/// Canonical spelling: modifiers in a fixed order, then the other keys.
pub fn canon(keys: &[Key]) -> String {
    let mut parts: Vec<&str> = ORDER.iter().copied().filter(|m| keys.iter().any(|k| k.as_str() == *m)).collect();
    parts.extend(keys.iter().map(|k| k.as_str()).filter(|k| !ORDER.contains(k)));
    parts.join("+")
}

/// Accelerator text as apps write it ("Ctrl+Shift+S", "Ctrl+Num +", "F5") in
/// canonical form, or None if it is not a key combination.
pub fn canon_text(text: &str) -> Option<String> {
    let t = text.trim().replace("Num ", "").replace("Numpad ", "");
    if t.is_empty() {
        return None;
    }
    let keys = windfall_core::command::parse_combo(&t).ok()?;
    Some(canon(&keys))
}

/// The label and accelerator of a menu string: "&Save\tCtrl+S".
pub fn split_menu_text(s: &str) -> (String, Option<String>) {
    let (label, accel) = match s.split_once('\t') {
        Some((l, a)) => (l, canon_text(a)),
        None => (s, None),
    };
    (label.replace("&&", "\u{1}").replace('&', "").replace('\u{1}', "&").trim().to_string(), accel)
}

fn has(keys: &[Key], k: &str) -> bool {
    keys.iter().any(|x| x.as_str() == k)
}

fn class_of(h: HWND) -> String {
    let mut buf = [0u16; 128];
    let n = unsafe { GetClassNameW(h, &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize])
}

fn children(top: HWND) -> Vec<HWND> {
    unsafe extern "system" fn add(h: HWND, l: LPARAM) -> windows::core::BOOL {
        let v = &mut *(l.0 as *mut Vec<HWND>);
        v.push(h);
        (v.len() < 2000).into()
    }
    let mut v: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumChildWindows(Some(top), Some(add), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

fn send(h: HWND, msg: u32, w: usize, l: isize) -> bool {
    let mut out = 0usize;
    unsafe { SendMessageTimeoutW(h, msg, WPARAM(w), LPARAM(l), SMTO_ABORTIFHUNG, 1500, Some(&mut out)).0 != 0 }
}

/// Route 1: shortcuts with a well-known meaning.
fn known(top: HWND, focus: HWND, combo: &str) -> Option<String> {
    if combo == "alt+f4" {
        unsafe { PostMessageW(Some(top), WM_CLOSE, WPARAM(0), LPARAM(0)).ok()? };
        return Some("closed the window (WM_CLOSE)".into());
    }
    let is_edit = |h: HWND| class_of(h).to_ascii_lowercase().contains("edit");
    // A window that was never active has no focused child; then use its only
    // edit control, if it has exactly one.
    let focus = if is_edit(focus) {
        focus
    } else if focus == top {
        let edits: Vec<HWND> = children(top).into_iter().filter(|&h| is_edit(h) && unsafe { IsWindowVisible(h).as_bool() }).collect();
        match edits.as_slice() {
            [one] => *one,
            _ => return None,
        }
    } else {
        return None;
    };
    let (msg, w, l, what) = match combo {
        "ctrl+c" | "ctrl+insert" => (WM_COPY, 0, 0, "copied"),
        "ctrl+x" | "shift+delete" => (WM_CUT, 0, 0, "cut"),
        "ctrl+v" | "shift+insert" => (WM_PASTE, 0, 0, "pasted"),
        "ctrl+z" => (WM_UNDO, 0, 0, "undone"),
        "ctrl+a" => (0x00B1 /* EM_SETSEL */, 0, -1, "selected all"),
        _ => return None,
    };
    send(focus, msg, w, l).then(|| format!("{what} (edit message)"))
}

/// Route 2: the classic menu bar.
fn menu(top: HWND, combo: &str) -> Result<Option<String>> {
    unsafe {
        let m = GetMenu(top);
        if m.is_invalid() {
            return Ok(None);
        }
        let mut stack = vec![(m, 0)];
        while let Some((m, depth)) = stack.pop() {
            for i in 0..GetMenuItemCount(Some(m)).max(0) {
                let sub = GetSubMenu(m, i);
                if !sub.is_invalid() {
                    if depth < 4 {
                        stack.push((sub, depth + 1));
                    }
                    continue;
                }
                let mut buf = [0u16; 256];
                let n = GetMenuStringW(m, i as u32, Some(&mut buf), MF_BYPOSITION);
                let (label, accel) = split_menu_text(&String::from_utf16_lossy(&buf[..n.max(0) as usize]));
                if accel.as_deref() != Some(combo) {
                    continue;
                }
                let state = GetMenuState(m, i as u32, MF_BYPOSITION);
                if state & (MF_GRAYED.0 | MF_DISABLED.0) != 0 {
                    bail!("\"{label}\" ({combo}) is disabled in this app right now");
                }
                if is_risky_name(&label) {
                    bail!("{combo} runs \"{label}\"; use press #N on it so you can confirm, or Drive mode");
                }
                let id = GetMenuItemID(m, i);
                if id == u32::MAX {
                    continue;
                }
                PostMessageW(Some(top), WM_COMMAND, WPARAM(id as usize), LPARAM(0))?;
                return Ok(Some(format!("ran menu \"{label}\"")));
            }
        }
        Ok(None)
    }
}

/// Route 4 for Chromium apps (VS Code, browsers): they ignore posted shortcuts.
/// The caller has just brought the window forward, so real keys reach it; they
/// are sent only while it is confirmed to be in front.
fn real_keys(top: HWND, keys: &[Key]) -> Option<Result<String>> {
    let ours = || crate::winlist::foreground().is_some_and(|f| crate::winlist::belongs(f.hwnd, top.0 as isize));
    let fits = class_of(top).starts_with("Chrome_WidgetWin") && !has(keys, "win") && keys.iter().any(|k| !k.is_modifier()) && ours();
    fits.then(|| crate::input::press(keys).map(|_| "ok".to_string()))
}

/// Route 4: post the keys while the target thread sees the modifiers held.
fn keystate(focus: HWND, keys: &[Key]) -> Result<String> {
    if crate::winlist::is_hung(focus) {
        bail!("the target window is not responding");
    }
    let mut mods = Vec::new();
    let mut main = Vec::new();
    for k in keys {
        let Some((v, ext, _)) = vk(k.as_str()) else { bail!("unknown key {k}") };
        if k.is_modifier() {
            mods.push(v);
        } else {
            main.push((v, ext));
        }
    }
    if main.is_empty() {
        bail!("a shortcut needs a key besides ctrl/alt/shift");
    }
    let alt = mods.contains(&VK_MENU);
    let ctrl = mods.contains(&VK_CONTROL);
    unsafe {
        let target = GetWindowThreadProcessId(focus, None);
        if target == 0 {
            bail!("target window is no longer valid");
        }
        let me = GetCurrentThreadId();
        let attached = target != me && AttachThreadInput(me, target, true).as_bool();
        if target != me && !attached {
            bail!("cannot attach to target window input queue; use Drive mode");
        }
        struct KeyStateGuard {
            me: u32,
            target: u32,
            attached: bool,
            changed: Vec<(usize, u8)>,
        }
        impl Drop for KeyStateGuard {
            fn drop(&mut self) {
                unsafe {
                    if !self.changed.is_empty() {
                        // Restore only the modifier bits we touched so concurrent
                        // user presses/releases on other keys are never clobbered.
                        let mut cur = [0u8; 256];
                        if GetKeyboardState(&mut cur).is_ok() {
                            for &(idx, old_bit) in &self.changed {
                                cur[idx] = (cur[idx] & !0x80) | old_bit;
                            }
                            let _ = SetKeyboardState(&cur);
                        }
                    }
                    if self.attached {
                        let _ = AttachThreadInput(self.me, self.target, false);
                    }
                }
            }
        }
        let mut guard = KeyStateGuard { me, target, attached, changed: Vec::new() };
        let mut st = [0u8; 256];
        let _ = GetKeyboardState(&mut st);
        for v in &mods {
            let mut to_set = vec![*v];
            if let Some(l) = match *v {
                VK_CONTROL => Some(VK_LCONTROL),
                VK_MENU => Some(VK_LMENU),
                VK_SHIFT => Some(VK_LSHIFT),
                _ => None,
            } {
                to_set.push(l);
            }
            for k in to_set {
                let idx = k.0 as usize;
                guard.changed.push((idx, st[idx] & 0x80));
                st[idx] |= 0x80;
            }
        }
        let _ = SetKeyboardState(&st);
        // With alt (and without ctrl) Windows sends system keys, flagged with bit 29.
        let (down, up, ctx) = if alt && !ctrl { (WM_SYSKEYDOWN, WM_SYSKEYUP, 1isize << 29) } else { (WM_KEYDOWN, WM_KEYUP, 0) };
        let post = |m: u32, v: u16, l: isize| PostMessageW(Some(focus), m, WPARAM(v as usize), LPARAM(l | crate::keys::scan_bits(v))).is_ok();
        let mut ok = true;
        for v in &mods {
            ok &= post(down, v.0, 1 | ctx);
        }
        for (v, ext) in &main {
            let l = 1 | ctx | if *ext { 1 << 24 } else { 0 };
            ok &= post(down, v.0, l);
            ok &= post(up, v.0, l | (3 << 30));
        }
        for v in mods.iter().rev() {
            ok &= post(up, v.0, 1 | ctx | (3 << 30));
        }
        // Synchronize with the target message queue instead of a blind 150 ms sleep.
        let mut out = 0usize;
        let _ = SendMessageTimeoutW(focus, WM_NULL, WPARAM(0), LPARAM(0), SMTO_ABORTIFHUNG, 150, Some(&mut out));
        drop(guard);
        if !ok {
            bail!("the app did not accept posted keys");
        }
    }
    Ok("posted with modifier state (look again to confirm it worked)".into())
}

/// Send a shortcut to `top` without focusing it. `focus` is the window that
/// would get the keys (the target thread's focus window).
pub fn press(top: HWND, focus: HWND, keys: &[Key]) -> Result<String> {
    let combo = canon(keys);
    // Window shortcuts Windows reserves for the shell: do what they mean.
    match combo.as_str() {
        "win+down" => {
            let maximized = unsafe { IsZoomed(top).as_bool() };
            return crate::winlist::set_window_state(top.0 as isize, if maximized { "restore" } else { "minimize" });
        }
        "win+up" => return crate::winlist::set_window_state(top.0 as isize, "maximize"),
        _ => {}
    }
    if has(keys, "win") {
        bail!("{combo} is a Windows shell shortcut and only works from the real keyboard; use open \"...\" or Drive mode");
    }
    if let Some(r) = known(top, focus, &combo) {
        return Ok(r);
    }
    if let Some(r) = menu(top, &combo)? {
        return Ok(r);
    }
    match crate::uia::invoke_accelerator(top.0 as isize, &combo) {
        Ok(Some(r)) => return Ok(r),
        Ok(None) => {}
        Err(e) => return Err(e),
    }
    if let Some(r) = real_keys(top, keys) {
        return r;
    }
    keystate(focus, keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accelerator_text_matches_combos() {
        let k = |s: &str| canon(&windfall_core::command::parse_combo(s).unwrap());
        assert_eq!(k("shift+ctrl+s"), "ctrl+shift+s");
        assert_eq!(canon_text("Ctrl+Shift+S").as_deref(), Some("ctrl+shift+s"));
        assert_eq!(canon_text("Ctrl+Num +").as_deref(), Some(k("ctrl+plus").as_str()));
        assert_eq!(canon_text("F5").as_deref(), Some("f5"));
        assert_eq!(split_menu_text("&Save\tCtrl+S"), ("Save".into(), Some("ctrl+s".into())));
        assert_eq!(split_menu_text("Save &As...\tCtrl+Shift+S").0, "Save As...");
        assert_eq!(split_menu_text("Tom && Jerry").0, "Tom & Jerry");
        assert_eq!(split_menu_text("E&xit").1, None);
    }
}
