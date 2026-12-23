//! Unicode clipboard text, with retries (another app may hold the clipboard).

use anyhow::{bail, Result};
use std::thread::sleep;
use std::time::Duration;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};

const CF_UNICODETEXT: u32 = 13;

fn open() -> Result<()> {
    for _ in 0..10 {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return Ok(());
        }
        sleep(Duration::from_millis(20));
    }
    bail!("the clipboard is busy")
}

pub fn get_text() -> Option<String> {
    open().ok()?;
    let r = unsafe {
        (|| {
            let h = GetClipboardData(CF_UNICODETEXT).ok()?;
            let g = HGLOBAL(h.0);
            let p = GlobalLock(g) as *const u16;
            if p.is_null() {
                return None;
            }
            let len = GlobalSize(g) / 2;
            let s = std::slice::from_raw_parts(p, len);
            let text = crate::from_wide(s);
            let _ = GlobalUnlock(g);
            Some(text)
        })()
    };
    unsafe {
        let _ = CloseClipboard();
    }
    r
}

pub fn set_text(text: &str) -> Result<()> {
    // Allocate and populate BEFORE EmptyClipboard so OOM never wipes the user's clipboard.
    let w = crate::wide(text);
    let g = unsafe { GlobalAlloc(GMEM_MOVEABLE, w.len() * 2)? };
    unsafe {
        let p = GlobalLock(g) as *mut u16;
        if p.is_null() {
            let _ = GlobalFree(Some(g));
            bail!("GlobalLock failed");
        }
        std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
        let _ = GlobalUnlock(g);
    }
    if let Err(e) = open() {
        unsafe {
            let _ = GlobalFree(Some(g));
        }
        return Err(e);
    }
    let r = unsafe {
        (|| -> Result<()> {
            EmptyClipboard()?;
            SetClipboardData(CF_UNICODETEXT, Some(HANDLE(g.0)))?;
            Ok(())
        })()
    };
    if r.is_err() {
        // Ownership only transfers to the system when SetClipboardData succeeds.
        unsafe {
            let _ = GlobalFree(Some(g));
        }
    }
    unsafe {
        let _ = CloseClipboard();
    }
    r
}
