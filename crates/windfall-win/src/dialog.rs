//! A native, topmost Yes/No confirmation (used by the CLI and the MCP server,
//! which have no window of their own). Times out to "No", and cancels promptly
//! if Esc-twice stop fires.

use crate::wide;
use crossbeam_channel::bounded;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumThreadWindows, GetClassNameW, MessageBoxW, PostMessageW, IDYES, MB_DEFBUTTON2, MB_ICONWARNING,
    MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, WM_CLOSE,
};

unsafe extern "system" fn close_dialog_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let mut cls = [0u16; 32];
    let n = GetClassNameW(hwnd, &mut cls);
    let name = String::from_utf16_lossy(&cls[..n.max(0) as usize]);
    if name == "#32770" {
        let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        let found = &*(lparam.0 as *const AtomicIsize);
        found.store(hwnd.0 as isize, Ordering::Relaxed);
    }
    true.into()
}

pub fn confirm(title: &str, text: &str, timeout: Duration) -> bool {
    if crate::desktop::secure_desktop_active() || crate::hooks::stop_requested() {
        return false;
    }
    let (tx, rx) = bounded(1);
    let tid = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let tid_w = tid.clone();
    let t = title.to_string();
    let body = format!("{text}\n\nAllow Windfall to do this? (No in {} s)", timeout.as_secs());
    std::thread::spawn(move || {
        tid_w.store(unsafe { GetCurrentThreadId() }, Ordering::SeqCst);
        let tw = wide(&t);
        let bw = wide(&body);
        let r = unsafe {
            MessageBoxW(
                None,
                PCWSTR(bw.as_ptr()),
                PCWSTR(tw.as_ptr()),
                MB_YESNO | MB_ICONWARNING | MB_TOPMOST | MB_SETFOREGROUND | MB_DEFBUTTON2,
            )
        };
        let _ = tx.send(r == IDYES);
    });
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if crate::hooks::stop_requested() {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(150)) {
            Ok(b) => return b,
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return false,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
        }
    }
    // Close only the dialog owned by the exact spawned thread (never global FindWindowW).
    let target_tid = tid.load(Ordering::SeqCst);
    if target_tid != 0 {
        let found = AtomicIsize::new(0);
        unsafe {
            let _ = EnumThreadWindows(target_tid, Some(close_dialog_proc), LPARAM(&found as *const _ as isize));
        }
    }
    false
}
