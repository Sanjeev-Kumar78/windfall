//! Per-Monitor-V2 DPI awareness: after this, GDI, UIA and SendInput all use
//! physical pixels. The manifest embedded in windfall.exe sets it too; this
//! call covers tests and other hosts.

use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};

pub fn make_dpi_aware() {
    unsafe {
        // Fails harmlessly when the manifest already set it.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}
