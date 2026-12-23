//! Low-level keyboard and mouse hooks: Esc twice stops everything, and the
//! user's own input pauses Drive mode. The hooks never swallow input, and the
//! callbacks only touch atomics (Windows drops hooks that take over ~1 s).

use crate::input::EVENT_TAG;
use anyhow::{bail, Result};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Instant;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_PAUSE};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, PostThreadMessageW, SetWindowsHookExW, UnhookWindowsHookEx, KBDLLHOOKSTRUCT,
    LLKHF_INJECTED, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN,
    WM_SYSKEYDOWN, WM_SYSKEYUP, WM_XBUTTONDOWN,
};

static STOP: AtomicBool = AtomicBool::new(false);
static TAKEOVER: AtomicBool = AtomicBool::new(false);
/// Watch for takeover only while Drive mode is posting input.
static WATCH: AtomicBool = AtomicBool::new(false);
static ESC_IS_DOWN: AtomicBool = AtomicBool::new(false);
static LAST_ESC_MS: AtomicU64 = AtomicU64::new(0);
static PREV_ESC_MS: AtomicU64 = AtomicU64::new(0);
/// Packed `(x as u32) << 32 | (y as u32)`, or `u64::MAX` when unset (no torn reads).
static AGENT_POS: AtomicU64 = AtomicU64::new(u64::MAX);
static STOP_COUNT: AtomicU32 = AtomicU32::new(0);
static HOOK_THREAD: AtomicU32 = AtomicU32::new(0);
static INSTALLED: AtomicBool = AtomicBool::new(false);
static INSTALL_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
static EPOCH: OnceLock<Instant> = OnceLock::new();

const ESC_WINDOW_MS: u64 = 1000;
const ESC_BURST_WINDOW_MS: u64 = 1800;
const MOVE_TOLERANCE: i32 = 24;

/// Monotonic milliseconds (immune to wall-clock / NTP jumps).
fn now_ms() -> u64 {
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn pack_pos(x: i32, y: i32) -> u64 {
    ((x as u32 as u64) << 32) | (y as u32 as u64)
}

fn unpack_pos(v: u64) -> Option<(i32, i32)> {
    (v != u64::MAX).then_some(((v >> 32) as u32 as i32, (v & 0xFFFF_FFFF) as u32 as i32))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserSignal {
    None,
    Stop,
    Takeover,
}

pub fn stop_requested() -> bool {
    STOP.load(Ordering::SeqCst)
}
pub fn takeover() -> bool {
    TAKEOVER.load(Ordering::SeqCst)
}
pub fn request_stop() {
    STOP.store(true, Ordering::SeqCst);
    STOP_COUNT.fetch_add(1, Ordering::SeqCst);
}
/// Number of stops so far (UI can watch it).
pub fn stop_count() -> u32 {
    STOP_COUNT.load(Ordering::SeqCst)
}
/// Clear only the user-takeover pause flag (when intentionally resuming Drive mode).
/// Leaves the emergency `Esc twice` STOP flag untouched.
pub fn clear_takeover() {
    TAKEOVER.store(false, Ordering::SeqCst);
}
/// Clear both flags (a new task starts, or the user resumes).
pub fn reset() {
    STOP.store(false, Ordering::SeqCst);
    TAKEOVER.store(false, Ordering::SeqCst);
}
pub fn set_watch(on: bool) {
    WATCH.store(on, Ordering::SeqCst);
    if !on {
        AGENT_POS.store(u64::MAX, Ordering::SeqCst);
    }
}
pub fn note_agent_pointer(x: i32, y: i32) {
    AGENT_POS.store(pack_pos(x, y), Ordering::SeqCst);
}
pub fn signal() -> UserSignal {
    if stop_requested() {
        UserSignal::Stop
    } else if takeover() {
        UserSignal::Takeover
    } else {
        UserSignal::None
    }
}

unsafe extern "system" fn kb_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let k = &*(lparam.0 as *const KBDLLHOOKSTRUCT);
        let injected = k.flags.0 & LLKHF_INJECTED.0 != 0;
        let ours = k.dwExtraInfo == EVENT_TAG;
        let msg = wparam.0 as u32;
        let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if !ours && !injected {
            if k.vkCode == VK_PAUSE.0 as u32 {
                if down {
                    request_stop();
                }
            } else if k.vkCode == VK_ESCAPE.0 as u32 {
                if up {
                    ESC_IS_DOWN.store(false, Ordering::SeqCst);
                } else if down && !ESC_IS_DOWN.swap(true, Ordering::SeqCst) {
                    // Ignore key auto-repeat while Esc is held down.
                    // Trigger on 2 taps within 1000 ms, or 3 taps within 1800 ms.
                    let now = now_ms();
                    let last = LAST_ESC_MS.swap(now, Ordering::SeqCst);
                    let prev = PREV_ESC_MS.swap(last, Ordering::SeqCst);
                    let double_tap = last != 0 && now.saturating_sub(last) <= ESC_WINDOW_MS;
                    let triple_burst = prev != 0 && now.saturating_sub(prev) <= ESC_BURST_WINDOW_MS;
                    if double_tap || triple_burst {
                        request_stop();
                        LAST_ESC_MS.store(0, Ordering::SeqCst);
                        PREV_ESC_MS.store(0, Ordering::SeqCst);
                    }
                }
            } else if down && WATCH.load(Ordering::SeqCst) {
                TAKEOVER.store(true, Ordering::SeqCst);
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && WATCH.load(Ordering::SeqCst) {
        let m = &*(lparam.0 as *const MSLLHOOKSTRUCT);
        let injected = m.flags & LLMHF_INJECTED != 0;
        if !injected && m.dwExtraInfo != EVENT_TAG {
            match wparam.0 as u32 {
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN | WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
                    TAKEOVER.store(true, Ordering::SeqCst);
                }
                WM_MOUSEMOVE => {
                    if let Some((ax, ay)) = unpack_pos(AGENT_POS.load(Ordering::SeqCst)) {
                        if (m.pt.x - ax).abs() > MOVE_TOLERANCE || (m.pt.y - ay).abs() > MOVE_TOLERANCE {
                            TAKEOVER.store(true, Ordering::SeqCst);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    CallNextHookEx(None, code, wparam, lparam)
}

pub struct Hooks;

impl Hooks {
    /// Install the hooks on their own thread (supports re-install after shutdown or transient failure).
    pub fn install() -> Result<()> {
        let _guard = INSTALL_LOCK.lock();
        if INSTALLED.load(Ordering::SeqCst) && HOOK_THREAD.load(Ordering::SeqCst) != 0 {
            return Ok(());
        }
        let _ = EPOCH.get_or_init(Instant::now);
        let (tx, rx) = crossbeam_channel::bounded::<bool>(1);
        let ok = std::thread::Builder::new()
            .name("windfall-hooks".into())
            .spawn(move || unsafe {
                HOOK_THREAD.store(GetCurrentThreadId(), Ordering::SeqCst);
                let hmod = GetModuleHandleW(None).ok();
                let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(kb_proc), hmod.map(|h| h.into()), 0);
                let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), hmod.map(|h| h.into()), 0);
                let ok = kb.is_ok() && ms.is_ok();
                if ok {
                    INSTALLED.store(true, Ordering::SeqCst);
                }
                let _ = tx.send(ok);
                if ok {
                    let mut msg = MSG::default();
                    loop {
                        let r = GetMessageW(&mut msg, None, 0, 0);
                        if r.0 <= 0 {
                            if r.0 == -1 {
                                request_stop();
                            }
                            break;
                        }
                    }
                }
                if let Ok(h) = kb {
                    let _ = UnhookWindowsHookEx(h);
                }
                if let Ok(h) = ms {
                    let _ = UnhookWindowsHookEx(h);
                }
                INSTALLED.store(false, Ordering::SeqCst);
                HOOK_THREAD.store(0, Ordering::SeqCst);
            })
            .ok()
            .and_then(|_| rx.recv_timeout(std::time::Duration::from_secs(3)).ok())
            .unwrap_or(false);
        if !ok {
            bail!("could not install the keyboard and mouse hooks; Esc twice would not work, so live modes are off");
        }
        Ok(())
    }

    pub fn installed() -> bool {
        INSTALLED.load(Ordering::SeqCst) && HOOK_THREAD.load(Ordering::SeqCst) != 0
    }

    pub fn shutdown() {
        let t = HOOK_THREAD.load(Ordering::SeqCst);
        if t != 0 {
            unsafe {
                let _ = PostThreadMessageW(t, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clear_takeover_keeps_emergency_stop() {
        reset();
        TAKEOVER.store(true, Ordering::SeqCst);
        let before = stop_count();
        request_stop();
        assert!(stop_count() > before);
        clear_takeover();
        assert!(!takeover());
        assert!(stop_requested());
        reset();
    }
}
