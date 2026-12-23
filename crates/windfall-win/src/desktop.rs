//! Is Windows showing a secure desktop (UAC prompt, lock screen, Ctrl+Alt+Del)?
//! Nothing can be captured or clicked there, so the agent pauses.

use crate::from_wide;
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetUserObjectInformationW, OpenInputDesktop, DESKTOP_ACCESS_FLAGS, DESKTOP_CONTROL_FLAGS,
    UOI_NAME,
};

pub fn input_desktop_name() -> Option<String> {
    unsafe {
        let desk = OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_ACCESS_FLAGS(0x0001)).ok()?;
        let mut buf = [0u16; 128];
        let mut needed = 0u32;
        let ok = GetUserObjectInformationW(
            windows::Win32::Foundation::HANDLE(desk.0),
            UOI_NAME,
            Some(buf.as_mut_ptr() as *mut _),
            (buf.len() * 2) as u32,
            Some(&mut needed),
        )
        .is_ok();
        let _ = CloseDesktop(desk);
        ok.then(|| from_wide(&buf))
    }
}

/// True when input goes to anything but the normal "Default" desktop, or
/// when a lock/UAC/credential UI process owns the foreground on "Default".
pub fn secure_desktop_active() -> bool {
    let other_desk = match input_desktop_name() {
        Some(n) => !n.eq_ignore_ascii_case("Default"),
        // OpenInputDesktop fails while the secure desktop has input.
        None => true,
    };
    if other_desk {
        return true;
    }
    if let Some(fg) = crate::winlist::foreground() {
        let exe = fg.exe.to_ascii_lowercase();
        if matches!(
            exe.as_str(),
            "lockapp.exe" | "logonui.exe" | "consent.exe" | "credentialuibroker.exe"
        ) {
            return true;
        }
    }
    false
}
