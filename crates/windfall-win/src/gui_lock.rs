//! One acting client at a time on this desktop.
//!
//! Two click streams on one desktop fight over focus, menus and dialogs, so
//! every batch of actions (an MCP `windfall_act`, a Live action, a panel task)
//! holds a named mutex shared by all Windfall processes in this session.
//! Reading the screen needs no lock. A crashed holder releases it (abandoned).

use anyhow::{bail, Result};
use std::time::{Duration, Instant};
use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex, WaitForSingleObject};

pub struct GuiLock {
    h: HANDLE,
    /// How long this caller waited for another client to finish.
    pub waited: Duration,
}

/// Wait up to `timeout` for the desktop to be free.
pub fn acquire(timeout: Duration) -> Result<GuiLock> {
    let start = Instant::now();
    unsafe {
        let h = CreateMutexW(None, false, w!("Local\\WindfallGuiLock"))?;
        let r = WaitForSingleObject(h, timeout.as_millis().min(u32::MAX as u128) as u32);
        if r == WAIT_OBJECT_0 || r == WAIT_ABANDONED {
            return Ok(GuiLock { h, waited: start.elapsed() });
        }
        let _ = CloseHandle(h);
        if r == WAIT_TIMEOUT {
            bail!("busy: another Windfall client has been acting on this desktop for {} s; try again when it finishes", timeout.as_secs());
        }
        bail!("could not take the desktop lock")
    }
}

impl Drop for GuiLock {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.h);
            let _ = CloseHandle(self.h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_holder_waits_then_gets_it() {
        let a = acquire(Duration::from_secs(1)).unwrap();
        let t = std::thread::spawn(|| acquire(Duration::from_millis(200)).map(|_| ()).is_err());
        assert!(t.join().unwrap(), "another thread must not get a held lock");
        let t = std::thread::spawn(|| {
            let l = acquire(Duration::from_secs(5)).unwrap();
            l.waited
        });
        std::thread::sleep(Duration::from_millis(300));
        drop(a);
        assert!(t.join().unwrap() >= Duration::from_millis(200));
    }
}
