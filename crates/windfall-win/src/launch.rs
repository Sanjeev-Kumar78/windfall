//! `open "Name"` and `reveal "path"`: apps, Store apps, folders, files, URLs.

use crate::wide;
use anyhow::{bail, Result};
use parking_lot::Mutex;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use windows::core::PCWSTR;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn system_exe(rel: &str) -> PathBuf {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let p = Path::new(&root).join("System32").join(rel);
    if p.exists() { p } else { PathBuf::from(rel) }
}

fn shell_open(file: &str, params: Option<&str>) -> Result<()> {
    unsafe {
        // ShellExecuteW requires COM initialization for .lnk/shell: targets.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    let f = wide(file);
    let p = params.map(wide);
    let verb = wide("open");
    let r = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(f.as_ptr()),
            p.as_ref().map(|p| PCWSTR(p.as_ptr())).unwrap_or(PCWSTR::null()),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if r.0 as isize <= 32 {
        bail!("Windows could not open {file:?} (code {})", r.0 as isize);
    }
    Ok(())
}

/// Expand only allowlisted path variables so secret env vars can never be
/// expanded or echoed back via error messages.
fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let var = &after[..end];
                if windfall_core::safety::is_safe_env_var(var) {
                    out.push_str(&std::env::var(var).unwrap_or_else(|_| format!("%{var}%")));
                } else {
                    out.push_str(&format!("%{var}%"));
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    if let Some(r) = out.strip_prefix("~\\").or_else(|| out.strip_prefix("~/")) {
        if let Ok(home) = std::env::var("USERPROFILE") {
            return format!("{home}\\{r}");
        }
    }
    out
}

fn known_folder(name: &str) -> Option<String> {
    let home = std::env::var("USERPROFILE").unwrap_or_default();
    let n = name.trim().to_lowercase();
    let n = n.trim_start_matches("my ").trim_end_matches(" folder");
    Some(match n {
        "desktop" => "shell:Desktop".into(),
        "documents" | "docs" => "shell:Personal".into(),
        "downloads" | "download" => "shell:Downloads".into(),
        "pictures" | "photos folder" => "shell:My Pictures".into(),
        "music" => "shell:My Music".into(),
        "videos" => "shell:My Video".into(),
        "home" | "user folder" | "profile" => home,
        "recycle bin" | "trash" | "bin" => "shell:RecycleBinFolder".into(),
        "this pc" | "my computer" | "computer" => "shell:MyComputerFolder".into(),
        "onedrive" => "shell:OneDrive".into(),
        "startup" => "shell:Startup".into(),
        "appdata" => "shell:AppData".into(),
        "temp" => std::env::var("TEMP").unwrap_or_default(),
        "network" => "shell:NetworkPlacesFolder".into(),
        "quick access" | "home folder" => "shell:::{679f85cb-0220-4080-b29b-5540cc05aab6}".into(),
        _ => return None,
    })
}

fn alias(name: &str) -> Option<&'static str> {
    Some(match name.trim().to_lowercase().as_str() {
        "file explorer" | "explorer" | "files" | "windows explorer" => "explorer.exe",
        "notepad" => "notepad.exe",
        "paint" | "mspaint" => "mspaint.exe",
        "command prompt" | "cmd" => "cmd.exe",
        "powershell" | "windows powershell" => "powershell.exe",
        "terminal" | "windows terminal" => "wt.exe",
        "task manager" => "taskmgr.exe",
        "control panel" => "control.exe",
        "settings" | "windows settings" => "ms-settings:",
        "edge" | "microsoft edge" => "msedge.exe",
        "chrome" | "google chrome" => "chrome.exe",
        "firefox" => "firefox.exe",
        "word" | "microsoft word" => "winword.exe",
        "excel" | "microsoft excel" => "excel.exe",
        "powerpoint" => "powerpnt.exe",
        "outlook" => "outlook.exe",
        "regedit" | "registry editor" => "regedit.exe",
        "snipping tool" => "ms-screenclip:",
        "calculator" | "calc" => "calculator:",
        "store" | "microsoft store" => "ms-windows-store:",
        "mail" => "outlookmail:",
        "camera" => "microsoft.windows.camera:",
        "clock" | "alarms" => "ms-clock:",
        "powertoys" => "powertoys",
        "vs code" | "vscode" | "visual studio code" | "code" => "code",
        _ => return None,
    })
}

fn walk_links(dir: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 4 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk_links(&p, out, depth + 1);
        } else if matches!(p.extension().and_then(|x| x.to_str()).map(|x| x.to_ascii_lowercase()).as_deref(), Some("lnk") | Some("url") | Some("appref-ms")) {
            out.push(p);
        }
    }
}

static LINKS: Mutex<Option<Vec<PathBuf>>> = Mutex::new(None);
static STORE_APPS: Mutex<Option<Vec<(String, String)>>> = Mutex::new(None);

fn start_menu_links() -> Vec<PathBuf> {
    let mut guard = LINKS.lock();
    if let Some(v) = guard.as_ref() {
        return v.clone();
    }
    let mut out = Vec::new();
    for base in [std::env::var("ProgramData").ok(), std::env::var("APPDATA").ok()].into_iter().flatten() {
        walk_links(&Path::new(&base).join("Microsoft\\Windows\\Start Menu\\Programs"), &mut out, 0);
    }
    *guard = Some(out.clone());
    out
}

/// (Name, AppID) from `Get-StartApps`, cached only on success.
fn store_apps() -> Vec<(String, String)> {
    {
        let guard = STORE_APPS.lock();
        if let Some(v) = guard.as_ref() {
            return v.clone();
        }
    }
    let ps = system_exe(r"WindowsPowerShell\v1.0\powershell.exe");
    let out = std::process::Command::new(ps)
        .args(["-NoProfile", "-NonInteractive", "-Command", "Get-StartApps | ForEach-Object { \"$($_.Name)`t$($_.AppID)\" }"])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    let Ok(o) = out else { return Vec::new() };
    if !o.status.success() {
        return Vec::new();
    }
    let list: Vec<(String, String)> = String::from_utf8_lossy(&o.stdout)
        .lines()
        .filter_map(|l| l.split_once('\t').map(|(a, b)| (a.trim().to_string(), b.trim().to_string())))
        .filter(|(a, b)| !a.is_empty() && !b.is_empty())
        .collect();
    if !list.is_empty() {
        *STORE_APPS.lock() = Some(list.clone());
    }
    list
}

/// Warm the caches in the background (Start Menu walk + Get-StartApps take ~1 s).
pub fn prefetch() {
    std::thread::spawn(|| {
        start_menu_links();
        store_apps();
    });
}

fn score(candidate: &str, want: &str) -> Option<u32> {
    let c = candidate.to_lowercase();
    if c == want {
        Some(0)
    } else if c.starts_with(want) {
        Some(10 + (c.len() - want.len()) as u32)
    } else if c.split(|ch: char| !ch.is_alphanumeric()).any(|w| w == want) {
        Some(50 + c.len() as u32)
    } else if want.len() >= 4 && c.contains(want) {
        Some(100 + c.len() as u32)
    } else {
        None
    }
}

/// What was opened, for the result line.
pub fn open(name: &str) -> Result<String> {
    let norm = windfall_core::safety::normalize_open_name(name);
    let raw = norm.as_str();
    if raw.is_empty() {
        bail!("open needs a name");
    }
    if raw.chars().any(|c| c == '"' || c == '\0' || c.is_control()) {
        bail!("open target contains invalid quote or control characters");
    }
    let lower = raw.to_lowercase();
    // URLs and protocol links.
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:") || lower.starts_with("ms-settings:") {
        shell_open(raw, None)?;
        return Ok(format!("opened {raw}"));
    }
    if lower.starts_with("www.") {
        shell_open(&format!("https://{raw}"), None)?;
        return Ok(format!("opened https://{raw}"));
    }
    if let Some(f) = known_folder(raw) {
        if f.is_empty() {
            bail!("known folder {raw:?} is not configured");
        }
        shell_open("explorer.exe", Some(&f))?;
        return Ok(format!("opened folder {raw}"));
    }
    let expanded = expand_env(raw);
    let p = Path::new(&expanded);
    if (expanded.contains('\\') || expanded.contains('/') || expanded.contains(':')) && p.exists() {
        shell_open(&expanded, None)?;
        return Ok(format!("opened {raw}"));
    }
    if let Some(a) = alias(raw) {
        if a.ends_with(':') {
            shell_open(a, None)?;
            return Ok(format!("opened {raw}"));
        }
        if shell_open(a, None).is_ok() {
            return Ok(format!("opened {raw}"));
        }
    }
    // Start Menu shortcuts.
    let want = lower.trim_end_matches(".exe").trim_end_matches(" app").to_string();
    let best = start_menu_links()
        .into_iter()
        .filter_map(|p| {
            let stem = p.file_stem()?.to_string_lossy().to_string();
            if stem.to_lowercase().contains("uninstall") {
                return None;
            }
            score(&stem, &want).map(|s| (s, p))
        })
        .min_by_key(|(s, _)| *s);
    if let Some((s, link)) = &best {
        if *s < 100 {
            shell_open(&link.to_string_lossy(), None)?;
            return Ok(format!("opened {}", link.file_stem().unwrap_or_default().to_string_lossy()));
        }
    }
    // Store / UWP apps.
    if let Some((_, (app, id))) = store_apps()
        .into_iter()
        .filter_map(|(n, id)| score(&n, &want).map(|s| (s, (n, id))))
        .min_by_key(|(s, _)| *s)
    {
        shell_open("explorer.exe", Some(&format!("shell:AppsFolder\\{id}")))?;
        return Ok(format!("opened {app}"));
    }
    if let Some((_, link)) = best {
        shell_open(&link.to_string_lossy(), None)?;
        return Ok(format!("opened {}", link.file_stem().unwrap_or_default().to_string_lossy()));
    }
    // App Paths / PATH (e.g. "chrome", "winword", "mspaint").
    let exe = if lower.ends_with(".exe") { raw.to_string() } else { format!("{raw}.exe") };
    if !exe.contains(' ') && shell_open(&exe, None).is_ok() {
        return Ok(format!("opened {exe}"));
    }
    bail!("could not find an app, folder or file called {raw:?}")
}

/// Show a file selected in File Explorer.
pub fn reveal(path: &str) -> Result<String> {
    let norm = windfall_core::safety::normalize_open_name(path);
    if norm.is_empty() || norm.chars().any(|c| c == '"' || c == '\0' || c.is_control()) {
        bail!("invalid path for reveal");
    }
    let expanded = expand_env(&norm);
    let p = Path::new(&expanded);
    if !p.exists() {
        bail!("no such file or folder: {norm}");
    }
    shell_open("explorer.exe", Some(&format!("/select,\"{}\"", p.display())))?;
    Ok(format!("revealed {norm}"))
}

/// PowerToys install, if any (optional integration).
pub fn powertoys_path() -> Option<PathBuf> {
    let candidates = [
        std::env::var("LOCALAPPDATA").ok().map(|l| PathBuf::from(l).join("PowerToys\\PowerToys.exe")),
        Some(PathBuf::from("C:\\Program Files\\PowerToys\\PowerToys.exe")),
    ];
    candidates.into_iter().flatten().find(|p| p.exists())
}

pub fn powertoys_running() -> bool {
    crate::winlist::top_windows().iter().any(|w| w.exe.starts_with("powertoys"))
        || std::process::Command::new(system_exe("tasklist.exe"))
            .args(["/FI", "IMAGENAME eq PowerToys.exe", "/NH"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains("powertoys.exe"))
            .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scoring() {
        assert_eq!(score("Notepad", "notepad"), Some(0));
        assert!(score("Visual Studio Code", "visual studio code").unwrap() < score("Visual Studio Code Insiders", "visual studio code").unwrap());
        assert!(score("Microsoft Edge", "edge").is_some());
        assert_eq!(score("Paint", "notepad"), None);
    }

    #[test]
    fn env_expansion() {
        std::env::set_var("WINDFALL_TEST_SECRET", "top-secret");
        assert_eq!(expand_env("%WINDFALL_TEST_SECRET%\\y"), "%WINDFALL_TEST_SECRET%\\y");
        if let Ok(tmp) = std::env::var("TEMP") {
            assert_eq!(expand_env("%TEMP%\\y"), format!("{tmp}\\y"));
        }
        assert_eq!(expand_env("100%"), "100%");
    }

    #[test]
    fn folders() {
        assert_eq!(known_folder("Downloads").as_deref(), Some("shell:Downloads"));
        assert_eq!(known_folder("my documents folder").as_deref(), Some("shell:Personal"));
        assert!(known_folder("notepad").is_none());
    }
}
