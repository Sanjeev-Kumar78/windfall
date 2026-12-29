//! `attach "file"`: give a file to the app that is asking for one. The app's
//! attach or upload button opens Windows' own file picker; this fills in the
//! path, presses Open and checks that the picker closed. No pointer, no keys.

use crate::winlist::{self, WindowInfo};
use crate::{from_wide, hooks, wide};
use anyhow::{bail, Result};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowExW, GetAncestor, GetDlgItem, IsWindowVisible, PostMessageW, SendMessageTimeoutW, BM_CLICK, GA_ROOTOWNER, SMTO_ABORTIFHUNG,
    WM_GETTEXT, WM_SETTEXT,
};

/// The "File name" box of an Open dialog (Save dialogs use another id, so a
/// file is never written by mistake) and its Open button.
const FILE_NAME: i32 = 1148;
const OPEN_BUTTON: i32 = 1;

fn home(sub: &str) -> Vec<PathBuf> {
    ["USERPROFILE", "OneDrive"].iter().filter_map(|v| std::env::var(v).ok()).map(|b| Path::new(&b).join(sub)).collect()
}

/// The newest finished file in `dirs` that `keep` accepts.
fn newest(dirs: &[PathBuf], keep: &dyn Fn(&str) -> bool) -> Option<PathBuf> {
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for e in dirs.iter().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten() {
        let Ok(m) = e.metadata() else { continue };
        let ext = e.path().extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
        if !m.is_file() || !keep(&ext) {
            continue;
        }
        let at = m.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        if best.as_ref().map_or(true, |(b, _)| at > *b) {
            best = Some((at, e.path()));
        }
    }
    best.map(|(_, p)| p)
}

/// The full path meant by `name`: a path, a file name in a usual folder,
/// "latest screenshot" or "latest download". Resolved before the user is
/// asked, so the question names the real file.
pub fn resolve(name: &str) -> Result<PathBuf> {
    let n = windfall_core::safety::normalize_open_name(name);
    if n.is_empty() || n.chars().any(|c| c == '"' || c.is_control()) {
        bail!("attach needs a file path");
    }
    match n.to_lowercase().as_str() {
        "latest screenshot" | "last screenshot" | "newest screenshot" => {
            return newest(&home("Pictures\\Screenshots"), &|x| matches!(x, "png" | "jpg" | "jpeg")).ok_or_else(|| anyhow::anyhow!("no screenshots in Pictures\\Screenshots"));
        }
        "latest download" | "last download" | "newest download" => {
            return newest(&home("Downloads"), &|x| !matches!(x, "crdownload" | "tmp" | "part" | "ini")).ok_or_else(|| anyhow::anyhow!("the Downloads folder has no files"));
        }
        _ => {}
    }
    let expanded = crate::launch::expand_env(&n);
    let p = Path::new(&expanded);
    if p.is_absolute() {
        if p.is_file() {
            return Ok(p.to_path_buf());
        }
        bail!("no such file: {expanded}");
    }
    // A bare name only; "..\\x" would point somewhere unclear.
    if !expanded.contains(['\\', '/', ':']) {
        for d in ["Downloads", "Desktop", "Documents", "Pictures", "Pictures\\Screenshots"] {
            if let Some(f) = home(d).into_iter().map(|d| d.join(&expanded)).find(|f| f.is_file()) {
                return Ok(f);
            }
        }
    }
    bail!("no file called {n:?} in Downloads, Desktop, Documents or Pictures; give the full path")
}

fn picker_edit(dlg: HWND) -> Option<HWND> {
    unsafe {
        let outer = GetDlgItem(Some(dlg), FILE_NAME).ok()?;
        // ComboBoxEx32 > ComboBox > Edit, or a plain Edit in old dialogs.
        let combo = FindWindowExW(Some(outer), None, w!("ComboBox"), PCWSTR::null()).unwrap_or(outer);
        Some(FindWindowExW(Some(combo), None, w!("Edit"), PCWSTR::null()).unwrap_or(outer))
    }
}

/// The open file picker that belongs to `target` (browsers run it in a helper
/// process, but its owner is still the browser window).
fn picker(target: &WindowInfo) -> Option<(HWND, HWND)> {
    let mut after = None;
    loop {
        let dlg = unsafe { FindWindowExW(None, after, w!("#32770"), PCWSTR::null()) }.ok().filter(|h| !h.is_invalid())?;
        after = Some(dlg);
        if !unsafe { IsWindowVisible(dlg).as_bool() } {
            continue;
        }
        let h = dlg.0 as isize;
        let owner = unsafe { GetAncestor(dlg, GA_ROOTOWNER) }.0 as isize;
        // Another window of the same app may have a picker open too: only a
        // picker with no owner at all is matched by its process.
        let ours = winlist::belongs(h, target.hwnd)
            || winlist::belongs(target.hwnd, h)
            || (owner == h && winlist::info(dlg).is_some_and(|w| w.pid == target.pid));
        if let Some(edit) = picker_edit(dlg).filter(|_| ours) {
            return Some((dlg, edit));
        }
    }
}

fn text_of(h: HWND) -> String {
    let mut buf = [0u16; 1024];
    unsafe {
        SendMessageTimeoutW(h, WM_GETTEXT, WPARAM(buf.len()), LPARAM(buf.as_mut_ptr() as isize), SMTO_ABORTIFHUNG, 1000, None);
    }
    from_wide(&buf)
}

fn until(limit: Duration, mut ok: impl FnMut() -> bool) -> Result<bool> {
    let t = Instant::now();
    loop {
        if ok() {
            return Ok(true);
        }
        if hooks::stop_requested() {
            bail!("stopped by the user");
        }
        if t.elapsed() >= limit {
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Give `file` (already resolved) to the target app's open file picker,
/// waiting a few seconds for one that is still opening.
pub fn attach(file: &str, target: &WindowInfo) -> Result<String> {
    if !Path::new(file).is_file() {
        bail!("no such file: {file}");
    }
    let mut found = None;
    until(Duration::from_secs(5), || {
        found = picker(target);
        found.is_some()
    })?;
    let Some((dlg, edit)) = found else {
        bail!("no file picker is open in {}: first press its attach or upload control (Attach, Upload, Add files, + or a paperclip), then attach", target.exe);
    };
    let path = wide(file);
    let set = until(Duration::from_secs(2), || {
        unsafe {
            SendMessageTimeoutW(edit, WM_SETTEXT, WPARAM(0), LPARAM(path.as_ptr() as isize), SMTO_ABORTIFHUNG, 1000, None);
        }
        // A picker that is still loading clears the box: check that it stays.
        std::thread::sleep(Duration::from_millis(120));
        text_of(edit).eq_ignore_ascii_case(file)
    })?;
    if !set {
        bail!("the file picker did not take the file name");
    }
    let button = unsafe { GetDlgItem(Some(dlg), OPEN_BUTTON) }?;
    unsafe { PostMessageW(Some(button), BM_CLICK, WPARAM(0), LPARAM(0)) }?;
    let gone = || !winlist::alive(dlg.0 as isize) || !unsafe { IsWindowVisible(dlg).as_bool() };
    if !until(Duration::from_secs(5), gone)? {
        if !unsafe { IsWindowEnabled(dlg).as_bool() } {
            bail!("the file picker refused {file:?} and shows a message; look at the screen");
        }
        bail!("the file picker is still open; the app may not accept this kind of file");
    }
    let name = Path::new(file).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    Ok(format!("gave {name} to {}; look that it shows as attached before sending", target.exe))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_paths_and_newest_files() {
        let d = std::env::temp_dir().join(format!("windfall-attach-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let (a, b, c) = (d.join("a.png"), d.join("b.png"), d.join("c.crdownload"));
        std::fs::write(&a, "1").unwrap();
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(&b, "2").unwrap();
        std::thread::sleep(Duration::from_millis(30));
        std::fs::write(&c, "3").unwrap();
        assert_eq!(newest(&[d.clone()], &|x| x == "png"), Some(b));
        assert_eq!(resolve(&a.display().to_string()).unwrap(), a);
        assert!(resolve(&d.join("none.png").display().to_string()).is_err());
        assert!(resolve(&d.display().to_string()).is_err(), "a folder is not a file");
        assert!(resolve("..\\secret.txt").is_err());
        for f in ["a.png", "b.png", "c.crdownload"] {
            let _ = std::fs::remove_file(d.join(f));
        }
        let _ = std::fs::remove_dir(&d);
    }
}
