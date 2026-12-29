//! `open "Name"` and `reveal "path"`: apps, Store apps, folders, files, URLs.

use crate::winlist::{self, WindowInfo};
use crate::{hooks, wide};
use anyhow::{anyhow, bail, Result};
use parking_lot::Mutex;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windows::core::{HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_CANCELLED};
use windows::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Threading::GetProcessId;
use windows::Win32::UI::Shell::{
    BHID_EnumItems, IEnumShellItems, IShellItem, SHCreateItemFromParsingName, ShellExecuteExW, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC,
    SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, SIGDN, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn system_exe(rel: &str) -> PathBuf {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
    let p = Path::new(&root).join("System32").join(rel);
    if p.exists() { p } else { PathBuf::from(rel) }
}

/// Ask Windows to open something, without error boxes. Returns the new
/// process id when Windows tells (0 otherwise). Success only means Windows
/// accepted the request: `wait_for_window` checks what really happened.
fn shell_open(file: &str, params: Option<&str>) -> Result<u32> {
    let f = wide(file);
    let p = params.map(wide);
    let verb = wide("open");
    unsafe {
        // COM is needed for .lnk and shell: targets.
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let mut i = SHELLEXECUTEINFOW {
            cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
            lpVerb: PCWSTR(verb.as_ptr()),
            lpFile: PCWSTR(f.as_ptr()),
            lpParameters: p.as_ref().map(|p| PCWSTR(p.as_ptr())).unwrap_or(PCWSTR::null()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        if let Err(e) = ShellExecuteExW(&mut i) {
            if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                bail!("the Windows permission prompt for {file:?} was declined");
            }
            bail!("Windows could not open {file:?}: {}", e.message());
        }
        if i.hProcess.is_invalid() {
            return Ok(0);
        }
        let pid = GetProcessId(i.hProcess);
        let _ = CloseHandle(i.hProcess);
        Ok(pid)
    }
}

/// Expand only allowlisted path variables so secret env vars can never be
/// expanded or echoed back via error messages.
pub(crate) fn expand_env(s: &str) -> String {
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

/// The Start menu name people mean by a short or old name.
fn full_name(want: &str) -> &str {
    match want {
        "explorer" | "files" | "windows explorer" | "my files" => "file explorer",
        "mspaint" | "ms paint" => "paint",
        "cmd" => "command prompt",
        "powershell" => "windows powershell",
        "windows terminal" => "terminal",
        "windows settings" => "settings",
        "edge" => "microsoft edge",
        "chrome" => "google chrome",
        "microsoft word" | "ms word" => "word",
        "microsoft excel" | "ms excel" => "excel",
        "microsoft powerpoint" | "ms powerpoint" | "power point" => "powerpoint",
        "regedit" => "registry editor",
        "calc" => "calculator",
        "store" | "app store" => "microsoft store",
        "alarms" | "alarm" | "timer" | "stopwatch" => "clock",
        "vs code" | "vscode" | "code" => "visual studio code",
        other => other,
    }
}

/// Program or link for well-known apps, tried when the Start menu lacks them
/// or its entry fails; the stem also tells which windows belong to the app.
fn alias(full: &str) -> Option<&'static str> {
    Some(match full {
        "file explorer" => "explorer.exe",
        "notepad" => "notepad.exe",
        "paint" => "mspaint.exe",
        "command prompt" => "cmd.exe",
        "windows powershell" => "powershell.exe",
        "terminal" => "wt.exe",
        "task manager" => "taskmgr.exe",
        "control panel" => "control.exe",
        "settings" => "ms-settings:",
        "microsoft edge" => "msedge.exe",
        "google chrome" => "chrome.exe",
        "firefox" => "firefox.exe",
        "word" => "winword.exe",
        "excel" => "excel.exe",
        "powerpoint" => "powerpnt.exe",
        "outlook" => "outlook.exe",
        "registry editor" => "regedit.exe",
        "snipping tool" => "ms-screenclip:",
        "calculator" => "calculator:",
        "microsoft store" => "ms-windows-store:",
        "mail" => "outlookmail:",
        "camera" => "microsoft.windows.camera:",
        "clock" => "ms-clock:",
        "visual studio code" => "code.exe",
        _ => return None,
    })
}

/// Sites people "open" by name, used when no app of that name is installed.
fn website(name: &str) -> Option<&'static str> {
    Some(match name {
        "youtube" => "https://www.youtube.com",
        "youtube music" => "https://music.youtube.com",
        "google" => "https://www.google.com",
        "gmail" | "google mail" => "https://mail.google.com",
        "google drive" => "https://drive.google.com",
        "google docs" => "https://docs.google.com/document",
        "google sheets" => "https://docs.google.com/spreadsheets",
        "google slides" => "https://docs.google.com/presentation",
        "google calendar" => "https://calendar.google.com",
        "google maps" | "maps" => "https://maps.google.com",
        "google meet" => "https://meet.google.com",
        "google photos" => "https://photos.google.com",
        "google colab" | "colab" => "https://colab.research.google.com",
        "google translate" => "https://translate.google.com",
        "gemini" => "https://gemini.google.com",
        "ai studio" | "google ai studio" => "https://aistudio.google.com",
        "github" => "https://github.com",
        "stack overflow" | "stackoverflow" => "https://stackoverflow.com",
        "chatgpt" | "chat gpt" => "https://chatgpt.com",
        "claude" => "https://claude.ai",
        "whatsapp" | "whatsapp web" => "https://web.whatsapp.com",
        "instagram" => "https://www.instagram.com",
        "facebook" => "https://www.facebook.com",
        "twitter" | "x" => "https://x.com",
        "linkedin" => "https://www.linkedin.com",
        "reddit" => "https://www.reddit.com",
        "discord" => "https://discord.com/app",
        "spotify" => "https://open.spotify.com",
        "netflix" => "https://www.netflix.com",
        "amazon" => "https://www.amazon.com",
        "wikipedia" => "https://www.wikipedia.org",
        "notion" => "https://www.notion.so",
        "figma" => "https://www.figma.com",
        "canva" => "https://www.canva.com",
        "leetcode" => "https://leetcode.com",
        "kaggle" => "https://www.kaggle.com",
        "hugging face" | "huggingface" => "https://huggingface.co",
        _ => return None,
    })
}

/// One Start menu entry: its name and the id Windows starts it by.
#[derive(Debug, Clone)]
struct StartApp {
    name: String,
    id: String,
}

static START_APPS: Mutex<Option<(Arc<Vec<StartApp>>, Instant)>> = Mutex::new(None);

/// Everything in the Start menu (desktop and Store apps), read from the shell's
/// Applications folder.
fn read_start_apps() -> Result<Vec<StartApp>> {
    unsafe fn text(i: &IShellItem, kind: SIGDN) -> Option<String> {
        let p: PWSTR = i.GetDisplayName(kind).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }
    let path = wide("shell:AppsFolder");
    let mut out = Vec::new();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let folder: IShellItem = SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let mut one = [None];
            let mut n = 0u32;
            if items.Next(&mut one, Some(&mut n)).is_err() || n == 0 {
                break;
            }
            let Some(i) = one[0].take() else { break };
            if let (Some(name), Some(id)) = (text(&i, SIGDN_NORMALDISPLAY), text(&i, SIGDN_PARENTRELATIVEPARSING)) {
                if !name.to_lowercase().contains("uninstall") && !id.is_empty() {
                    out.push(StartApp { name, id });
                }
            }
        }
    }
    Ok(out)
}

/// The cached list; read again when older than `max_age` (new installs).
fn start_apps(max_age: Duration) -> Arc<Vec<StartApp>> {
    let mut g = START_APPS.lock();
    if let Some((v, at)) = g.as_ref() {
        if at.elapsed() <= max_age {
            return v.clone();
        }
    }
    let v = Arc::new(read_start_apps().unwrap_or_default());
    if !v.is_empty() {
        *g = Some((v.clone(), Instant::now()));
    }
    v
}

/// Read the Start menu in the background, so the first `open` is instant.
pub fn prefetch() {
    std::thread::spawn(|| {
        start_apps(Duration::from_secs(3600));
    });
}

/// Letters and digits only: "What's App" and "WhatsApp" are the same.
fn squash(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Edits (insert, delete, replace) between two words.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == *cb { prev } else { prev + 1 };
            prev = row[j + 1];
            row[j + 1] = cost.min(row[j] + 1).min(prev + 1);
        }
    }
    row[b.len()]
}

/// Lower is better: 0-1 the same name, then a prefix, a whole word, a part,
/// and last a small misspelling ("spotfy", or a misheard word).
fn score(candidate: &str, want: &str) -> Option<u32> {
    let c = candidate.to_lowercase();
    let (sc, sw) = (squash(candidate), squash(want));
    if sw.is_empty() {
        return None;
    }
    if c == want {
        Some(0)
    } else if sc == sw {
        Some(1)
    } else if c.starts_with(want) {
        Some(10 + (c.len() - want.len()) as u32)
    } else if c.split(|ch: char| !ch.is_alphanumeric()).any(|w| w == want) {
        Some(100 + c.len() as u32)
    } else if want.len() >= 4 && c.contains(want) {
        Some(300 + c.len() as u32)
    } else {
        let slack = match sw.chars().count() {
            0..=4 => 0,
            5..=8 => 1,
            _ => 2,
        };
        let d = distance(&sc, &sw);
        (d <= slack).then_some(600 + d as u32)
    }
}

fn best_app(apps: &[StartApp], want: &str) -> Option<(u32, StartApp)> {
    apps.iter().filter_map(|a| score(&a.name, want).map(|s| (s, a))).min_by_key(|(s, a)| (*s, a.name.len())).map(|(s, a)| (s, a.clone()))
}

/// What `open` did: a name for people, and the window that is now in front
/// (None for things that need not show a new one, such as a browser tab).
#[derive(Debug, Clone)]
pub struct Opened {
    pub what: String,
    pub window: Option<WindowInfo>,
}

/// Which windows belong to the thing being opened.
struct Expect {
    /// Lowercase names a title may equal or end with.
    names: Vec<String>,
    /// Exe names without ".exe".
    exes: Vec<String>,
}

impl Expect {
    fn matches(&self, w: &WindowInfo) -> bool {
        let stem = w.exe.trim_end_matches(".exe");
        let title = winlist::norm_title(&w.title);
        self.exes.iter().any(|e| e == stem)
            || self.names.iter().any(|n| {
                title == *n || title.ends_with(&format!(" - {n}")) || squash(stem) == squash(n)
            })
    }
}

/// Apps where "open" should start fresh: bringing an old window forward would
/// put the next typed words into a document that is already open.
const DOCUMENT_APPS: &[&str] = &["notepad", "winword", "excel", "powerpnt", "mspaint", "wordpad", "cmd", "powershell", "windowsterminal"];

thread_local! {
    static QUIET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `open` without pulling the window in front of what the user is doing.
pub fn open_behind(name: &str) -> Result<Opened> {
    QUIET.with(|q| q.set(true));
    let r = open(name);
    QUIET.with(|q| q.set(false));
    r
}

fn bring_forward(w: &WindowInfo) -> WindowInfo {
    if winlist::is_minimized(w) {
        let _ = winlist::set_window_state(w.hwnd, "restore");
    }
    if QUIET.with(|q| q.get()) {
        return winlist::info_of(w.hwnd).unwrap_or_else(|| w.clone());
    }
    if !winlist::foreground().is_some_and(|f| f.hwnd == w.hwnd) {
        winlist::activate(w.handle());
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(250) && !winlist::foreground().is_some_and(|f| f.hwnd == w.hwnd) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    winlist::info_of(w.hwnd).unwrap_or_else(|| w.clone())
}

/// Wait for the app's window after `launch` ran: a new window of the app, its
/// existing window coming forward, or (after a moment) any other new window.
fn wait_for_window(before: &[WindowInfo], pid: u32, expect: &Expect, limit: Duration) -> Result<Option<WindowInfo>> {
    let start = Instant::now();
    let known = |h: isize| before.iter().any(|b| b.hwnd == h);
    while start.elapsed() < limit {
        if hooks::stop_requested() {
            bail!("stopped by the user");
        }
        let now = winlist::app_windows();
        let fresh = |w: &&WindowInfo| !known(w.hwnd) && !w.rect.is_empty();
        if let Some(w) = now.iter().filter(fresh).find(|w| expect.matches(w) || (pid != 0 && w.pid == pid)) {
            return Ok(Some(bring_forward(w)));
        }
        let waited = start.elapsed();
        // One-window apps show the window they already had.
        if let Some(w) = now.iter().find(|w| known(w.hwnd) && expect.matches(w)) {
            let front = winlist::foreground().is_some_and(|f| f.hwnd == w.hwnd);
            let was_front = before.first().is_some_and(|b| b.hwnd == w.hwnd);
            if (front && !was_front) || waited > Duration::from_millis(1500) {
                return Ok(Some(bring_forward(w)));
            }
        }
        if waited > Duration::from_millis(1200) {
            if let Some(w) = now.iter().find(fresh) {
                return Ok(Some(bring_forward(w)));
            }
        }
        if waited > Duration::from_millis(1500) {
            if let Some(w) = winlist::other_desktop_windows().iter().find(|w| expect.matches(w)) {
                return Ok(Some(bring_forward(w)));
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    Ok(None)
}

/// Folders, files and web pages: Explorer or the browser may show them in a
/// window that is already open, so a changed title counts as well.
fn open_place(file: &str, params: Option<&str>, what: String) -> Result<Opened> {
    let before = winlist::app_windows();
    let front = winlist::foreground().map(|w| w.hwnd);
    let pid = shell_open(file, params)?;
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(3000) {
        if hooks::stop_requested() {
            bail!("stopped by the user");
        }
        let now = winlist::app_windows();
        let hit = now
            .iter()
            .find(|w| !before.iter().any(|b| b.hwnd == w.hwnd))
            .or_else(|| now.iter().find(|w| before.iter().any(|b| b.hwnd == w.hwnd && b.title != w.title) && winlist::foreground().is_some_and(|f| f.hwnd == w.hwnd)))
            .or_else(|| now.iter().find(|w| Some(w.hwnd) != front && winlist::foreground().is_some_and(|f| f.hwnd == w.hwnd)))
            .or_else(|| now.iter().find(|w| pid != 0 && w.pid == pid));
        if let Some(w) = hit {
            return Ok(Opened { what, window: Some(bring_forward(w)) });
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(Opened { what: format!("{what} (Windows accepted it, but no window changed; look before relying on it)"), window: None })
}

/// The app's window that is already there, brought forward as the taskbar would.
fn already_open(windows: &[WindowInfo], label: &str, expect: &Expect) -> Option<Opened> {
    if expect.exes.iter().any(|e| DOCUMENT_APPS.contains(&e.as_str())) {
        return None;
    }
    let w = winlist::preferred_of(windows.iter().filter(|w| expect.matches(w) && !winlist::is_floating(w)))?;
    Some(Opened { what: format!("{label} (it was already open)"), window: Some(bring_forward(w)) })
}

/// Windows accepted the request: wait for the window that proves it.
fn started(label: &str, before: &[WindowInfo], pid: u32, expect: &Expect) -> Result<Opened> {
    match wait_for_window(before, pid, expect, Duration::from_secs(10))? {
        Some(w) => Ok(Opened { what: label.to_string(), window: Some(w) }),
        None => Err(anyhow!("{label} was started but shows no window after 10 s; it may still be loading or run in the tray, so look before opening it again")),
    }
}

fn open_app(label: &str, attempts: &[String], expect: &Expect) -> Result<Opened> {
    let before = winlist::app_windows();
    if let Some(o) = already_open(&before, label, expect) {
        return Ok(o);
    }
    let mut last = anyhow!("nothing to start for {label}");
    for a in attempts {
        match shell_open(a, None) {
            Ok(pid) => return started(label, &before, pid, expect),
            Err(e) if e.to_string().contains("declined") => return Err(e),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Open an app, folder, file or website, and wait until its window shows.
/// "Opened" means a window is there, not that Windows took the request.
pub fn open(name: &str) -> Result<Opened> {
    let norm = windfall_core::safety::normalize_open_name(name);
    let raw = norm.as_str();
    if raw.is_empty() {
        bail!("open needs a name");
    }
    if raw.chars().any(|c| c == '"' || c == '\0' || c.is_control()) {
        bail!("open target contains invalid quote or control characters");
    }
    let lower = raw.to_lowercase();
    if ["http://", "https://", "mailto:", "ms-settings:"].iter().any(|p| lower.starts_with(p)) {
        return open_place(raw, None, raw.to_string());
    }
    if let Some(url) = windfall_core::safety::web_address(raw) {
        return open_place(&url, None, url.clone());
    }
    if let Some(f) = known_folder(raw) {
        if f.is_empty() {
            bail!("known folder {raw:?} is not configured");
        }
        return open_place("explorer.exe", Some(&f), format!("the {raw} folder"));
    }
    let expanded = expand_env(raw);
    let p = Path::new(&expanded);
    if (expanded.contains('\\') || expanded.contains('/') || expanded.contains(':')) && p.exists() {
        return open_place(&expanded, None, raw.to_string());
    }

    let want = lower.trim_end_matches(".exe").trim_end_matches(" app").trim().to_string();
    // "whats app" loses its last word on the way here ("the Clock app").
    let want = if ["whats", "what's"].contains(&want.as_str()) { "whatsapp".to_string() } else { want };
    let full = full_name(&want).to_string();
    let known = alias(&full);
    let known_exe = known.and_then(|a| a.strip_suffix(".exe")).map(|stem| if stem == "wt" { "windowsterminal" } else { stem });
    // A window with exactly this name needs no look at the Start menu.
    if !known_exe.is_some_and(|e| DOCUMENT_APPS.contains(&e)) {
        let e = Expect { names: vec![full.clone()], exes: known_exe.map(str::to_string).into_iter().collect() };
        if let Some(o) = already_open(&winlist::app_windows(), raw, &e) {
            return Ok(o);
        }
    }
    // A known program starts without waiting for the Start menu list.
    if let (Some(a), Some(exe)) = (known, known_exe) {
        if START_APPS.try_lock().map_or(true, |g| g.is_none()) {
            let e = Expect { names: vec![full.clone()], exes: vec![exe.to_string()] };
            let before = winlist::app_windows();
            if let Ok(pid) = shell_open(a, None) {
                return started(raw, &before, pid, &e);
            }
        }
    }
    let mut hit = best_app(&start_apps(Duration::from_secs(3600)), &full);
    if hit.as_ref().map_or(true, |(s, _)| *s > 1) && known.is_none() {
        // Perhaps installed since the list was read.
        hit = best_app(&start_apps(Duration::from_secs(20)), &full).or(hit);
    }
    let exact = hit.as_ref().is_some_and(|(s, _)| *s <= 1);
    if !exact && known.is_none() {
        if let Some(url) = website(&want) {
            return open_place(url, None, url.to_string());
        }
    }
    let mut names = vec![full.clone()];
    let mut exes = Vec::new();
    let mut attempts = Vec::new();
    let mut label = raw.to_string();
    if let Some((_, app)) = hit.filter(|_| exact || known.is_none()) {
        // A loose match must not reach a shell that the safety gate would have
        // asked about under its real name.
        if windfall_core::safety::is_shell_app(&app.name) && !windfall_core::safety::is_shell_app(&want) {
            bail!("the closest match is {}, which needs your OK: ask for it by its full name", app.name);
        }
        names.push(winlist::norm_title(&app.name));
        if app.id.to_lowercase().ends_with(".exe") {
            if let Some(stem) = Path::new(&app.id).file_stem() {
                exes.push(stem.to_string_lossy().to_lowercase());
            }
        }
        attempts.push(format!("shell:AppsFolder\\{}", app.id));
        label = app.name;
    }
    if let Some(a) = known {
        exes.extend(known_exe.map(str::to_string));
        attempts.push(a.to_string());
    }
    if attempts.is_empty() {
        // App Paths / PATH ("winword", "obs64").
        if !want.contains(' ') {
            exes.push(want.clone());
            if let Ok(o) = open_app(raw, &[format!("{want}.exe")], &Expect { names, exes }) {
                return Ok(o);
            }
        }
        bail!("could not find an app, folder or file called {raw:?}");
    }
    exes.dedup();
    names.dedup();
    let listed = attempts[0].starts_with("shell:");
    open_app(&label, &attempts, &Expect { names, exes }).map_err(|e| {
        if !listed && e.to_string().starts_with("Windows could not open") {
            anyhow!("could not find {raw:?}: it does not seem to be installed on this PC")
        } else {
            e
        }
    })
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
        assert_eq!(score("WhatsApp", "what's app"), Some(1));
        assert!(score("Visual Studio Code", "visual studio code").unwrap() < score("Visual Studio Code Insiders", "visual studio code").unwrap());
        assert!(score("Microsoft Edge", "edge").is_some());
        assert!(score("Spotify", "spotfy").is_some(), "one missing letter");
        assert_eq!(score("Paint", "notepad"), None);
        assert_eq!(score("Word", "work"), None, "short names must match exactly");
        assert_eq!(distance("kitten", "sitting"), 3);
    }

    #[test]
    fn picks_the_closest_start_menu_entry() {
        let apps: Vec<StartApp> = ["Notepad++", "Notepad", "WordPad", "Word", "Spotify"].iter().map(|n| StartApp { name: n.to_string(), id: n.to_string() }).collect();
        let pick = |w: &str| best_app(&apps, w).map(|(_, a)| a.name);
        assert_eq!(pick("notepad").as_deref(), Some("Notepad"));
        assert_eq!(pick("word").as_deref(), Some("Word"));
        assert_eq!(pick("spotifi").as_deref(), Some("Spotify"));
        assert_eq!(pick("blender"), None);
    }

    #[test]
    fn windows_that_belong_to_an_app() {
        let w = |exe: &str, title: &str| WindowInfo { hwnd: 1, title: title.into(), class: String::new(), pid: 1, exe: exe.into(), rect: windfall_core::Rect::new(0, 0, 9, 9) };
        let e = Expect { names: vec!["spotify".into()], exes: vec![] };
        assert!(e.matches(&w("spotify.exe", "Some Song - Artist")));
        assert!(e.matches(&w("applicationframehost.exe", "Spotify")));
        assert!(!e.matches(&w("chrome.exe", "Spotify - Google Chrome")), "a browser tab is not the app");
    }

    #[test]
    #[ignore = "reads this PC's Start menu"]
    fn reads_the_start_menu() {
        let t = Instant::now();
        let v = read_start_apps().unwrap();
        println!("{} entries in {} ms", v.len(), t.elapsed().as_millis());
        assert!(v.len() > 10);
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
