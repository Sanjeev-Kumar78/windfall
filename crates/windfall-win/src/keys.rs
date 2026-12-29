//! Windfall key names → virtual-key codes.

use windows::Win32::UI::Input::KeyboardAndMouse::*;

/// The key's scan code, placed for a key message. Chromium apps such as VS Code
/// match shortcuts by the physical key and ignore messages without it.
pub fn scan_bits(vk: u16) -> isize {
    let s = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) };
    ((s & 0xff) as isize) << 16
}

/// (vk, extended, needs_shift) for a canonical key name.
/// Characters are resolved through the current keyboard layout.
pub fn vk(name: &str) -> Option<(VIRTUAL_KEY, bool, bool)> {
    let e = |v: VIRTUAL_KEY| Some((v, true, false));
    let n = |v: VIRTUAL_KEY| Some((v, false, false));
    match name {
        "ctrl" => n(VK_CONTROL),
        "alt" => n(VK_MENU),
        "shift" => n(VK_SHIFT),
        "win" => e(VK_LWIN),
        "enter" => n(VK_RETURN),
        "tab" => n(VK_TAB),
        "esc" => n(VK_ESCAPE),
        "space" => n(VK_SPACE),
        "backspace" => n(VK_BACK),
        "delete" => e(VK_DELETE),
        "insert" => e(VK_INSERT),
        "home" => e(VK_HOME),
        "end" => e(VK_END),
        "pageup" => e(VK_PRIOR),
        "pagedown" => e(VK_NEXT),
        "up" => e(VK_UP),
        "down" => e(VK_DOWN),
        "left" => e(VK_LEFT),
        "right" => e(VK_RIGHT),
        "capslock" => n(VK_CAPITAL),
        "printscreen" => e(VK_SNAPSHOT),
        "menu" => e(VK_APPS),
        "numlock" => e(VK_NUMLOCK),
        "scrolllock" => n(VK_SCROLL),
        "pause" => n(VK_PAUSE),
        "volumeup" => e(VK_VOLUME_UP),
        "volumedown" => e(VK_VOLUME_DOWN),
        "volumemute" => e(VK_VOLUME_MUTE),
        "playpause" => e(VK_MEDIA_PLAY_PAUSE),
        "nexttrack" => e(VK_MEDIA_NEXT_TRACK),
        "prevtrack" => e(VK_MEDIA_PREV_TRACK),
        f if f.starts_with('f') && f.len() > 1 && f[1..].chars().all(|c| c.is_ascii_digit()) => {
            let k: u16 = f[1..].parse().ok()?;
            (1..=24).contains(&k).then(|| (VIRTUAL_KEY(VK_F1.0 + k - 1), false, false))
        }
        s => {
            let mut chars = s.chars();
            let c = chars.next()?;
            if chars.next().is_some() {
                return None;
            }
            if c.is_ascii_alphabetic() {
                return n(VIRTUAL_KEY(c.to_ascii_uppercase() as u16));
            }
            if c.is_ascii_digit() {
                return n(VIRTUAL_KEY(c as u16));
            }
            // Punctuation: ask the active layout.
            let r = unsafe { VkKeyScanW(c as u16) };
            if r == -1 {
                return None;
            }
            let vk = VIRTUAL_KEY((r as u16) & 0xff);
            let shift = (r as u16 >> 8) & 1 != 0;
            Some((vk, false, shift))
        }
    }
}
