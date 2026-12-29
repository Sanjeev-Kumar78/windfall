//! Windows, processes, focus and elevation.

use crate::{from_wide, wide};
use windfall_core::Rect;
use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentProcessId, GetCurrentThreadId, OpenProcess, OpenProcessToken,
    QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, FindWindowExW, GetAncestor, GetClassNameW, GetForegroundWindow, GetWindowRect,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsHungAppWindow, IsIconic, IsWindowVisible,
    SetForegroundWindow, ShowWindow, WindowFromPoint, GA_ROOT, SW_RESTORE, ChildWindowFromPointEx, GetWindowLongW, CWP_SKIPDISABLED,
    CWP_SKIPINVISIBLE, CWP_SKIPTRANSPARENT, GWL_EXSTYLE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub title: String,
    pub class: String,
    pub pid: u32,
    /// Lowercase exe file name, e.g. "notepad.exe".
    pub exe: String,
    pub rect: Rect,
}

impl WindowInfo {
    pub fn handle(&self) -> HWND {
        HWND(self.hwnd as *mut _)
    }
    pub fn is_own(&self) -> bool {
        self.pid == unsafe { GetCurrentProcessId() }
    }

    /// Ours, or another running Windfall (including renamed running binaries like `windfall.exe.old`).
    pub fn is_windfall(&self) -> bool {
        self.is_own()
            || self.exe.eq_ignore_ascii_case("windfall.exe")
            || self.exe.to_ascii_lowercase().starts_with("windfall.exe.")
            || self.title == "Windfall overlay"
    }
}

pub fn exe_name(pid: u32) -> String {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return String::new();
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit(['\\', '/']).next().unwrap_or("").to_ascii_lowercase()
    }
}

pub fn window_rect(hwnd: HWND) -> Rect {
    unsafe {
        let mut r = RECT::default();
        // Extended frame bounds exclude the invisible resize border.
        if DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as *mut _, std::mem::size_of::<RECT>() as u32).is_err() {
            let _ = GetWindowRect(hwnd, &mut r);
        }
        Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
    }
}

pub fn info(hwnd: HWND) -> Option<WindowInfo> {
    if hwnd.is_invalid() {
        return None;
    }
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        let mut buf = vec![0u16; (len + 1) as usize];
        GetWindowTextW(hwnd, &mut buf);
        let mut cls = [0u16; 256];
        GetClassNameW(hwnd, &mut cls);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        let class = from_wide(&cls);
        // Store (UWP) apps live in an ApplicationFrameHost frame; the app itself
        // owns the hosted CoreWindow. Report the real app process.
        if class == "ApplicationFrameWindow" {
            if let Some(child) = hosted_core(hwnd, &from_wide(&buf)) {
                let mut cpid = 0u32;
                GetWindowThreadProcessId(child, Some(&mut cpid));
                if cpid != 0 {
                    pid = cpid;
                }
            }
        }
        Some(WindowInfo {
            hwnd: hwnd.0 as isize,
            title: from_wide(&buf),
            class,
            pid,
            exe: exe_name(pid),
            rect: window_rect(hwnd),
        })
    }
}

/// The Store app window hosted by an ApplicationFrameHost frame: its child
/// CoreWindow when shown, or (when the app was opened in the background or is
/// suspended) the separate, cloaked top-level CoreWindow with the same title.
pub fn hosted_core(frame: HWND, title: &str) -> Option<HWND> {
    let core = wide("Windows.UI.Core.CoreWindow");
    unsafe {
        if let Ok(child) = FindWindowExW(Some(frame), None, windows::core::PCWSTR(core.as_ptr()), None) {
            if !child.is_invalid() {
                return Some(child);
            }
        }
        if title.is_empty() {
            return None;
        }
        let t = wide(title);
        FindWindowExW(None, None, windows::core::PCWSTR(core.as_ptr()), windows::core::PCWSTR(t.as_ptr())).ok().filter(|h| !h.is_invalid())
    }
}

pub fn foreground() -> Option<WindowInfo> {
    unsafe { info(GetForegroundWindow()) }
}

fn cloaked(hwnd: HWND) -> bool {
    let mut v: u32 = 0;
    unsafe {
        DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut v as *mut _ as *mut _, 4).is_ok() && v != 0
    }
}

unsafe extern "system" fn enum_proc(hwnd: HWND, data: LPARAM) -> BOOL {
    let list = &mut *(data.0 as *mut Vec<HWND>);
    if IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() && !cloaked(hwnd) {
        list.push(hwnd);
    }
    true.into()
}

/// Visible top-level windows in z-order (topmost first), excluding ours.
pub fn top_windows() -> Vec<WindowInfo> {
    let mut hwnds: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut hwnds as *mut _ as isize));
    }
    hwnds
        .into_iter()
        .filter_map(info)
        .filter(|w| !w.is_windfall() && !w.title.is_empty() && !w.rect.is_empty())
        // Real app windows first: tool windows (palettes, overlays) are never the app "in front".
        .filter(|w| unsafe { GetWindowLongW(HWND(w.hwnd as *mut _), GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0 })
        .collect()
}

/// Small always-on-top windows: picture-in-picture video, a Meet or Teams
/// call floating over the screen, sticky notes, widgets. They are often the
/// foreground window, but they are never the app the user means.
pub fn is_floating(w: &WindowInfo) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{IsZoomed, WS_EX_TOPMOST};
    let h = w.handle();
    let ex = unsafe { GetWindowLongW(h, GWL_EXSTYLE) as u32 };
    if ex & WS_EX_TOPMOST.0 == 0 || unsafe { IsZoomed(h).as_bool() } {
        return false;
    }
    let (cx, cy) = w.rect.center();
    let m = crate::capture::monitor_at(cx, cy).rect;
    let area = w.rect.w as i64 * w.rect.h as i64;
    let screen = (m.w as i64 * m.h as i64).max(1);
    area * 100 / screen < 45
}

unsafe extern "system" fn enum_all(hwnd: HWND, data: LPARAM) -> BOOL {
    let list = &mut *(data.0 as *mut Vec<HWND>);
    if IsWindowVisible(hwnd).as_bool() && (IsIconic(hwnd).as_bool() || !cloaked(hwnd)) {
        list.push(hwnd);
    }
    true.into()
}

/// App windows in z-order, minimized ones included (what Alt+Tab shows).
pub fn app_windows() -> Vec<WindowInfo> {
    let mut hwnds: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_all), LPARAM(&mut hwnds as *mut _ as isize));
    }
    hwnds
        .into_iter()
        .filter(|h| unsafe { GetWindowLongW(*h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0 })
        .filter_map(info)
        .filter(|w| {
            !w.is_windfall()
                && !w.title.is_empty()
                && w.class != "Progman"
                && w.exe != "textinputhost.exe"
                && !w.title.eq_ignore_ascii_case("PopupHost")
        })
        .collect()
}

unsafe extern "system" fn enum_other_desktops(hwnd: HWND, data: LPARAM) -> BOOL {
    let list = &mut *(data.0 as *mut Vec<HWND>);
    let mut v: u32 = 0;
    let ok = DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &mut v as *mut _ as *mut _, 4).is_ok();
    // 2 = DWM_CLOAKED_SHELL: hidden because it lives on another virtual desktop.
    if ok && v == 2 && IsWindowVisible(hwnd).as_bool() {
        list.push(hwnd);
    }
    true.into()
}

/// App windows on other virtual desktops. Activating one makes Windows switch
/// to its desktop. Store apps are left out: a suspended one looks the same.
pub fn other_desktop_windows() -> Vec<WindowInfo> {
    let mut hwnds: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_other_desktops), LPARAM(&mut hwnds as *mut _ as isize));
    }
    hwnds
        .into_iter()
        .filter(|h| unsafe { GetWindowLongW(*h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0 })
        .filter_map(info)
        .filter(|w| !w.is_windfall() && !w.title.is_empty() && w.class != "ApplicationFrameWindow" && w.class != "Windows.UI.Core.CoreWindow" && w.class != "Progman")
        .collect()
}

/// Does the window still exist?
pub fn alive(h: isize) -> bool {
    unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(HWND(h as *mut _))).as_bool() }
}

pub fn info_of(h: isize) -> Option<WindowInfo> {
    info(HWND(h as *mut _))
}

/// Is the window minimized?
pub fn is_minimized(w: &WindowInfo) -> bool {
    unsafe { IsIconic(w.handle()).as_bool() }
}

/// Lowercase, without the invisible characters some apps put in titles
/// (Edge writes "Microsoft\u{200b} Edge"), with one kind of dash and space.
pub fn norm_title(s: &str) -> String {
    let s: String = s
        .chars()
        .filter(|c| !matches!(c, '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{2060}' | '\u{feff}' | '\u{200e}' | '\u{200f}'))
        .map(|c| if matches!(c, '\u{2013}' | '\u{2014}' | '\u{2012}') { '-' } else { c })
        .collect();
    s.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The best window for a spoken or typed name: "chrome", "edge", "Google
/// Colab", "Untitled - Notepad". Title words beat app names; floating
/// windows lose to normal ones. A browser tab's title ("New tab - Personal -
/// Microsoft Edge") that is not the window's active tab falls back to the
/// window named by its trailing part ("Personal - Microsoft Edge").
///
/// "W3" (the number shown in window lists) names one exact window.
pub fn find_window(name: &str) -> Option<WindowInfo> {
    find_windows(name).into_iter().next()
}

/// Every window that fits `name` equally well, the best choice first: the
/// window the task already uses, then the most recently used one. More than
/// one means the name does not tell copies of an app apart.
pub fn find_windows(name: &str) -> Vec<WindowInfo> {
    let n = norm_title(name.trim().trim_matches('"'));
    if n.is_empty() {
        return Vec::new();
    }
    if let Some(w) = by_number(&n) {
        return vec![w];
    }
    let look = |pool: &[WindowInfo]| {
        let parts: Vec<&str> = n.split(" - ").collect();
        (0..parts.len()).map(|i| find_window_exact(&parts[i..].join(" - "), pool)).find(|v| !v.is_empty()).unwrap_or_default()
    };
    let mut hits = look(&app_windows());
    if hits.is_empty() {
        hits = look(&other_desktop_windows());
    }
    prefer(&mut hits, &PREFERRED.lock());
    hits
}

/// Windows the running task uses, most recent first (empty: no task).
static PREFERRED: parking_lot::Mutex<Vec<isize>> = parking_lot::Mutex::new(Vec::new());

pub fn set_preferred(windows: Vec<isize>) {
    *PREFERRED.lock() = windows;
}

/// Move the windows in `first` to the front, in that order; the rest keep theirs.
fn prefer(hits: &mut [WindowInfo], first: &[isize]) {
    hits.sort_by_key(|w| first.iter().position(|h| *h == w.hwnd).unwrap_or(usize::MAX));
}

/// The app's window to reuse among several: the task's own one first.
pub fn preferred_of<'a>(pool: impl Iterator<Item = &'a WindowInfo>) -> Option<&'a WindowInfo> {
    let first = PREFERRED.lock();
    pool.min_by_key(|w| first.iter().position(|h| *h == w.hwnd).unwrap_or(usize::MAX))
}

/// Numbers given to windows, in the order they were first listed. A number is
/// never used again, even when Windows reuses the handle for another app.
static NUMBERS: parking_lot::Mutex<Vec<(isize, u32)>> = parking_lot::Mutex::new(Vec::new());

/// The window's lasting number, shown as `W3`: titles change and repeat, this does not.
pub fn number(w: &WindowInfo) -> usize {
    let mut g = NUMBERS.lock();
    if let Some(i) = g.iter().rposition(|k| *k == (w.hwnd, w.pid)) {
        return i + 1;
    }
    g.push((w.hwnd, w.pid));
    g.len()
}

fn by_number(n: &str) -> Option<WindowInfo> {
    let i: usize = n.strip_prefix('w')?.parse().ok()?;
    let (h, pid) = *NUMBERS.lock().get(i.checked_sub(1)?)?;
    info_of(h).filter(|w| alive(h) && w.pid == pid)
}

/// The window that owns this one (a dialog's app window), if any.
fn owner(h: isize) -> Option<isize> {
    use windows::Win32::UI::WindowsAndMessaging::{GetWindow, GW_OWNER};
    unsafe { GetWindow(HWND(h as *mut _), GW_OWNER) }.ok().filter(|o| !o.is_invalid()).map(|o| o.0 as isize)
}

/// Is top-level window `h` part of `target`: the window itself, a dialog it
/// owns, or one of its menus? Another window of the same app is not, even
/// though browsers, Explorer and Notepad run them all in one process.
pub fn belongs(h: isize, target: isize) -> bool {
    let mut cur = Some(h);
    for _ in 0..8 {
        match cur {
            Some(c) if c == target => return true,
            Some(c) => cur = owner(c),
            None => break,
        }
    }
    // Menus and drop-downs often have no owner, and never a title.
    unsafe {
        let (a, b) = (HWND(h as *mut _), HWND(target as *mut _));
        GetWindowTextLengthW(a) == 0 && {
            let (mut pa, mut pb) = (0u32, 0u32);
            GetWindowThreadProcessId(a, Some(&mut pa));
            GetWindowThreadProcessId(b, Some(&mut pb));
            let mut cls = [0u16; 64];
            GetClassNameW(a, &mut cls);
            pa != 0 && pa == pb && !matches!(from_wide(&cls).as_str(), "Shell_TrayWnd" | "Shell_SecondaryTrayWnd" | "WorkerW")
        }
    }
}

/// The dialog that blocks this window (Save as, a question), if one is open.
pub fn blocking_dialog(h: isize) -> Option<WindowInfo> {
    use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
    use windows::Win32::UI::WindowsAndMessaging::{GetWindow, GW_ENABLEDPOPUP};
    let hwnd = HWND(h as *mut _);
    unsafe {
        if IsWindowEnabled(hwnd).as_bool() {
            return None;
        }
        let d = GetWindow(hwnd, GW_ENABLEDPOPUP).ok()?;
        if d.is_invalid() || d == hwnd || !IsWindowVisible(d).as_bool() {
            return None;
        }
        info(d).filter(|w| !w.rect.is_empty())
    }
}

/// Still there and not hidden (some apps only hide a window they "close").
pub fn usable(h: isize) -> bool {
    alive(h) && unsafe { IsWindowVisible(HWND(h as *mut _)).as_bool() }
}

/// Milliseconds since Windows started, on the clock `last_input` uses.
pub fn tick() -> u32 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount() }
}

/// When the mouse or keyboard was last used (`tick` time).
pub fn last_input() -> u32 {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut i = LASTINPUTINFO { cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe {
        let _ = GetLastInputInfo(&mut i);
    }
    i.dwTime
}

fn find_window_exact(n: &str, pool: &[WindowInfo]) -> Vec<WindowInfo> {
    // "code.exe" is how lists name the app; "setup.exe - Notepad" is a title.
    let app = n.strip_suffix(".exe").unwrap_or(n);
    let n = n.to_string();
    let alias = match app {
        "edge" | "microsoft edge" => "msedge",
        "chrome" | "google chrome" => "chrome",
        "explorer" | "file explorer" | "files" => "explorer",
        "word" => "winword",
        "excel" => "excel",
        "powerpoint" => "powerpnt",
        "vs code" | "vscode" | "visual studio code" => "code",
        "terminal" => "windowsterminal",
        "settings" => "systemsettings",
        other => other,
    };
    let words: Vec<&str> = n.split_whitespace().collect();
    let mut best: (i32, Vec<WindowInfo>) = (i32::MIN, Vec::new());
    for w in pool.iter().cloned() {
        let title = norm_title(&w.title);
        let stem = w.exe.trim_end_matches(".exe");
        let mut score = if title == n {
            100
        } else if title.contains(&n) {
            80
        } else if stem == alias || stem == app {
            60
        } else if !words.is_empty() && words.iter().all(|x| title.contains(x)) {
            50
        } else if stem.contains(alias) {
            30
        } else {
            continue;
        };
        if is_floating(&w) {
            score -= 25;
        }
        if is_minimized(&w) {
            score -= 10;
        }
        // Ties stay in z-order: the most recently used one first.
        if score > best.0 {
            best = (score, vec![w]);
        } else if score == best.0 {
            best.1.push(w);
        }
    }
    best.1
}

/// The app window under a point, looking *through* Windfall's own windows
/// (the always-on-top panel and the overlay are not what the model sees):
/// the top-level window in z-order that contains the point, and the deepest
/// child under it.
pub fn target_at(x: i32, y: i32) -> Option<(HWND, WindowInfo)> {
    window_at(x, y, &|w| !w.is_windfall())
}

/// The part of window `target` under a point (its open menu or dialog first),
/// looking through whatever covers it: the user may be working on top.
pub fn within(target: isize, x: i32, y: i32) -> Option<(HWND, WindowInfo)> {
    window_at(x, y, &|w| belongs(w.hwnd, target))
}

fn window_at(x: i32, y: i32, fits: &dyn Fn(&WindowInfo) -> bool) -> Option<(HWND, WindowInfo)> {
    let mut hwnds: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut hwnds as *mut _ as isize));
    }
    for h in hwnds {
        let ex = unsafe { GetWindowLongW(h, GWL_EXSTYLE) as u32 };
        if ex & WS_EX_TRANSPARENT.0 != 0 {
            continue;
        }
        let r = window_rect(h);
        if !r.contains(x, y) {
            continue;
        }
        let Some(w) = info(h) else { continue };
        if !fits(&w) {
            continue;
        }
        // Descend to the deepest visible child at the point.
        let mut cur = h;
        unsafe {
            for _ in 0..32 {
                let mut p = POINT { x, y };
                let _ = windows::Win32::Graphics::Gdi::ScreenToClient(cur, &mut p);
                let c = ChildWindowFromPointEx(cur, p, CWP_SKIPINVISIBLE | CWP_SKIPTRANSPARENT | CWP_SKIPDISABLED);
                if c.is_invalid() || c == cur {
                    break;
                }
                cur = c;
            }
        }
        return Some((cur, w));
    }
    None
}

/// The top-level window under a physical point.
pub fn root_at(x: i32, y: i32) -> Option<WindowInfo> {
    unsafe {
        let h = WindowFromPoint(POINT { x, y });
        if h.is_invalid() {
            return None;
        }
        info(GetAncestor(h, GA_ROOT))
    }
}

pub fn child_at(x: i32, y: i32) -> HWND {
    unsafe { WindowFromPoint(POINT { x, y }) }
}

pub fn is_hung(hwnd: HWND) -> bool {
    unsafe { IsHungAppWindow(hwnd).as_bool() }
}

/// Does the process run elevated (admin)? Medium-integrity input cannot reach it (UIPI).
pub fn is_elevated(pid: u32) -> bool {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            // Cannot even query: treat as protected.
            return true;
        };
        let mut token = HANDLE::default();
        let mut elevated = false;
        if OpenProcessToken(h, TOKEN_QUERY, &mut token).is_ok() {
            let mut e = TOKEN_ELEVATION::default();
            let mut len = 0u32;
            if GetTokenInformation(token, TokenElevation, Some(&mut e as *mut _ as *mut _), std::mem::size_of::<TOKEN_ELEVATION>() as u32, &mut len).is_ok() {
                elevated = e.TokenIsElevated != 0;
            }
            let _ = CloseHandle(token);
        }
        let _ = CloseHandle(h);
        elevated
    }
}

pub fn self_elevated() -> bool {
    is_elevated(unsafe { GetCurrentProcessId() })
}

/// Bring a window to the front despite the foreground lock.
pub fn activate(hwnd: HWND) -> bool {
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        if SetForegroundWindow(hwnd).as_bool() {
            return true;
        }
        let fg = GetForegroundWindow();
        let fg_thread = GetWindowThreadProcessId(fg, None);
        let me = GetCurrentThreadId();
        let attached = fg_thread != 0 && fg_thread != me && AttachThreadInput(me, fg_thread, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let ok = SetForegroundWindow(hwnd).as_bool();
        let _ = SetFocus(Some(hwnd));
        if attached {
            let _ = AttachThreadInput(me, fg_thread, false);
        }
        ok || GetForegroundWindow() == hwnd
    }
}

/// Find the newest visible window of an exe (for `open` follow-up).
pub fn find_by_exe(exe: &str) -> Option<WindowInfo> {
    let exe = exe.to_ascii_lowercase();
    top_windows().into_iter().find(|w| w.exe == exe)
}

pub fn title_contains(needle: &str) -> Option<WindowInfo> {
    let n = needle.to_lowercase();
    top_windows().into_iter().find(|w| w.title.to_lowercase().contains(&n))
}

unsafe extern "system" fn own_proc(hwnd: HWND, data: LPARAM) -> BOOL {
    let list = &mut *(data.0 as *mut Vec<HWND>);
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid == GetCurrentProcessId() {
        list.push(hwnd);
    }
    true.into()
}

/// Hide every window of this process from screen capture (Windows 10 2004+),
/// so the model never reads Windfall's own panel. Call after windows appear.
///
/// `WINDFALL_VISIBLE_IN_CAPTURE=1` keeps them visible, for taking screenshots
/// of the panel itself (docs, bug reports). The model then sees the panel too.
pub fn exclude_own_from_capture() {
    if std::env::var("WINDFALL_VISIBLE_IN_CAPTURE").as_deref() == Ok("1") {
        return;
    }
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE};
    let mut hwnds: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(own_proc), LPARAM(&mut hwnds as *mut _ as isize));
        for h in hwnds {
            let _ = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE);
        }
    }
}

/// Visible non-Windfall top-level windows protected from screen capture via
/// `SetWindowDisplayAffinity` (`WDA_MONITOR` / `WDA_EXCLUDEFROMCAPTURE`),
/// including `WS_EX_TOOLWINDOW` floating bars (e.g. screen-recorder controls).
/// Uses only documented Win32 APIs and never attempts to capture their pixels.
pub fn capture_excluded_windows(area: Rect) -> Vec<WindowInfo> {
    use windows::Win32::UI::WindowsAndMessaging::GetWindowDisplayAffinity;
    if area.is_empty() {
        return Vec::new();
    }
    let mut hwnds: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut hwnds as *mut _ as isize));
    }
    let mut out = Vec::new();
    for h in hwnds {
        let ex = unsafe { GetWindowLongW(h, GWL_EXSTYLE) as u32 };
        if ex & WS_EX_TRANSPARENT.0 != 0 {
            continue;
        }
        let mut aff: u32 = 0;
        let ok = unsafe { GetWindowDisplayAffinity(h, &mut aff).is_ok() };
        if !ok || aff == 0 {
            continue;
        }
        let Some(w) = info(h) else { continue };
        if w.is_windfall() || w.rect.is_empty() || w.rect.intersect(&area).is_empty() {
            continue;
        }
        out.push(w);
    }
    out
}

/// Topmost visible capture-excluded window covering physical point `(x, y)`, if any.
pub fn capture_excluded_at(x: i32, y: i32) -> Option<WindowInfo> {
    capture_excluded_windows(Rect::new(x, y, 1, 1)).into_iter().next()
}

/// Bring one of our own windows to the front by title.
pub fn focus_own(title: &str) {
    let mut hwnds: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(own_proc), LPARAM(&mut hwnds as *mut _ as isize));
    }
    for h in hwnds {
        if let Some(i) = info(h) {
            if i.title == title {
                activate(h);
                return;
            }
        }
    }
}

/// Holds the "a panel is running" mark while the panel lives.
pub struct PanelGuard(HANDLE);

impl Drop for PanelGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Claim the one panel of this Windows session; None when another has it.
pub fn claim_panel() -> Option<PanelGuard> {
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    unsafe {
        let h = CreateMutexW(None, false, windows::core::w!("Local\\WindfallPanel")).ok()?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let _ = CloseHandle(h);
            return None;
        }
        Some(PanelGuard(h))
    }
}

unsafe extern "system" fn enum_every(hwnd: HWND, data: LPARAM) -> BOOL {
    (*(data.0 as *mut Vec<HWND>)).push(hwnd);
    true.into()
}

/// Bring the running panel (another process) to the front, waiting up to
/// `wait` for one that is still starting.
pub fn show_other_panel(title: &str, wait: std::time::Duration) -> bool {
    let start = std::time::Instant::now();
    loop {
        let mut hwnds: Vec<HWND> = Vec::new();
        unsafe {
            let _ = EnumWindows(Some(enum_every), LPARAM(&mut hwnds as *mut _ as isize));
        }
        let panel = hwnds
            .into_iter()
            .filter(|h| unsafe { IsWindowVisible(*h).as_bool() })
            .filter_map(info)
            .find(|w| w.title == title && !w.is_own() && w.exe.starts_with("windfall"));
        if let Some(w) = panel {
            return activate(w.handle());
        }
        if start.elapsed() >= wait {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

fn snap_rect(work: Rect, cur: Rect, side: &str, resizable: bool) -> anyhow::Result<(i32, i32, i32, i32)> {
    if !resizable {
        let (x, y) = match side {
            "left" => (work.x, work.y + (work.h - cur.h) / 2),
            "right" => (work.x + work.w - cur.w, work.y + (work.h - cur.h) / 2),
            "top" => (work.x + (work.w - cur.w) / 2, work.y),
            "bottom" => (work.x + (work.w - cur.w) / 2, work.y + work.h - cur.h),
            "tl" => (work.x, work.y),
            "tr" => (work.x + work.w - cur.w, work.y),
            "bl" => (work.x, work.y + work.h - cur.h),
            "br" => (work.x + work.w - cur.w, work.y + work.h - cur.h),
            "center" => (work.x + (work.w - cur.w) / 2, work.y + (work.h - cur.h) / 2),
            other => anyhow::bail!("unknown snap side {other}"),
        };
        return Ok((x, y, cur.w, cur.h));
    }
    let hw = work.w / 2;
    let hh = work.h / 2;
    Ok(match side {
        "left" => (work.x, work.y, hw, work.h),
        "right" => (work.x + hw, work.y, work.w - hw, work.h),
        "top" => (work.x, work.y, work.w, hh),
        "bottom" => (work.x, work.y + hh, work.w, work.h - hh),
        "tl" => (work.x, work.y, hw, hh),
        "tr" => (work.x + hw, work.y, work.w - hw, hh),
        "bl" => (work.x, work.y + hh, hw, work.h - hh),
        "br" => (work.x + hw, work.y + hh, work.w - hw, work.h - hh),
        "center" => {
            let cw = work.w * 7 / 10;
            let ch = work.h * 7 / 10;
            (work.x + (work.w - cw) / 2, work.y + (work.h - ch) / 2, cw, ch)
        }
        other => anyhow::bail!("unknown snap side {other}"),
    })
}

#[allow(dead_code)]
fn _unused() -> Vec<u16> {
    wide("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snap_preserves_size_for_fixed_dialogs() {
        let work = Rect::new(0, 0, 1920, 1040);
        let dlg = Rect::new(100, 100, 500, 380);
        assert_eq!(snap_rect(work, dlg, "center", false).unwrap(), (710, 330, 500, 380));
        assert_eq!(snap_rect(work, dlg, "right", false).unwrap(), (1420, 330, 500, 380));
        assert_eq!(snap_rect(work, dlg, "center", true).unwrap(), (288, 156, 1344, 728));
    }

    fn mk(hwnd: isize, exe: &str, title: &str) -> WindowInfo {
        WindowInfo { hwnd, title: title.into(), class: String::new(), pid: 7, exe: exe.into(), rect: Rect::new(0, 0, 900, 700) }
    }

    #[test]
    fn copies_of_one_app_are_all_found_and_the_tasks_own_comes_first() {
        let pool = [mk(11, "notepad.exe", "Untitled - Notepad"), mk(12, "notepad.exe", "Untitled - Notepad"), mk(13, "notepad.exe", "todo.txt - Notepad")];
        let ids = |v: &[WindowInfo]| v.iter().map(|w| w.hwnd).collect::<Vec<_>>();
        let mut hits = find_window_exact("untitled - notepad", &pool);
        assert_eq!(ids(&hits), [11, 12]);
        prefer(&mut hits, &[12]);
        assert_eq!(ids(&hits), [12, 11]);
        // A title that names one of them is not ambiguous.
        assert_eq!(ids(&find_window_exact("todo.txt", &pool)), [13]);
        assert_eq!(find_window_exact("notepad", &pool).len(), 3);
        assert_eq!(find_window_exact("notepad.exe", &pool).len(), 3);
    }

    #[test]
    fn window_numbers_last_and_are_never_reused() {
        let (a, b) = (mk(-501, "a.exe", "same"), mk(-502, "a.exe", "same"));
        let (na, nb) = (number(&a), number(&b));
        assert_ne!(na, nb);
        assert_eq!(number(&WindowInfo { title: "renamed".into(), ..a.clone() }), na);
        // Windows gave the handle to another program.
        assert!(number(&WindowInfo { pid: 8, ..a }) > nb);
    }

    #[test]
    fn capture_excluded_empty_rect_returns_empty() {
        assert!(capture_excluded_windows(Rect::new(0, 0, 0, 0)).is_empty());
    }

    #[test]
    fn is_windfall_matches_renamed_backups() {
        let mk = |exe: &str, title: &str| WindowInfo {
            hwnd: 0, title: title.into(), class: String::new(), pid: 1, exe: exe.into(), rect: Rect::new(0, 0, 10, 10),
        };
        assert!(mk("windfall.exe", "Windfall").is_windfall());
        assert!(mk("windfall.exe.wave5bak", "Windfall overlay").is_windfall());
        assert!(mk("other.exe", "Windfall overlay").is_windfall());
        assert!(!mk("cap.exe", "Cap").is_windfall());
    }
}

/// Minimize, maximize, restore, close, move to another monitor (`monitor:N`),
/// or snap (`snap:left|right|top|bottom|center`) a top-level window without
/// focusing it or moving the pointer (works in every mode). Returns what happened.
pub fn set_window_state(h: isize, action: &str) -> anyhow::Result<String> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::UI::WindowsAndMessaging::{
        IsIconic, IsZoomed, PostMessageW, SetWindowPos, ShowWindow, ShowWindowAsync,
        SWP_NOACTIVATE, SWP_NOZORDER, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, WM_CLOSE,
    };
    let hwnd = HWND(h as *mut _);
    unsafe {
        if let Some(n_str) = action.strip_prefix("monitor:") {
            let n: u32 = n_str.parse().map_err(|_| anyhow::anyhow!("bad monitor number {n_str:?}"))?;
            let all = crate::capture::monitors();
            let dst = all.iter().copied().find(|m| m.index == n)
                .ok_or_else(|| anyhow::anyhow!("no display #{n} (found {} display(s))", all.len()))?;
            let was_min = IsIconic(hwnd).as_bool();
            let was_max = IsZoomed(hwnd).as_bool();
            if was_min || was_max {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let restore_start = std::time::Instant::now();
                while IsZoomed(hwnd).as_bool() && restore_start.elapsed() < std::time::Duration::from_millis(120) {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
            let cur = window_rect(hwnd);
            let w = cur.w.clamp(200, dst.rect.w.max(200));
            let h_px = cur.h.clamp(150, dst.rect.h.max(150));
            let x = dst.rect.x + (dst.rect.w - w) / 2;
            let y = dst.rect.y + (dst.rect.h - h_px) / 2;
            SetWindowPos(hwnd, None, x, y, w, h_px, SWP_NOZORDER | SWP_NOACTIVATE)?;
            if was_max {
                let _ = ShowWindowAsync(hwnd, SW_MAXIMIZE);
                let max_start = std::time::Instant::now();
                while !IsZoomed(hwnd).as_bool() && max_start.elapsed() < std::time::Duration::from_millis(250) {
                    std::thread::sleep(std::time::Duration::from_millis(25));
                }
                // Let DWM finish the maximize transition so the next screenshot isn't ghosted.
                std::thread::sleep(std::time::Duration::from_millis(80));
            }
            return Ok(format!("moved to display {n}{}", if was_max { " (maximized)" } else { "" }));
        }
        if let Some(side) = action.strip_prefix("snap:") {
            use windows::Win32::UI::WindowsAndMessaging::{GWL_STYLE, SWP_NOSIZE, WS_THICKFRAME};
            if IsIconic(hwnd).as_bool() || IsZoomed(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let hm = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
            let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
            let work = if GetMonitorInfoW(hm, &mut mi).as_bool() {
                let r = mi.rcWork;
                Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
            } else {
                let c = window_rect(hwnd).center();
                crate::capture::monitor_at(c.0, c.1).rect
            };
            let cur = window_rect(hwnd);
            let resizable = (GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_THICKFRAME.0) != 0;
            let (x, y, w, h_px) = snap_rect(work, cur, side, resizable)?;
            let flags = if resizable { SWP_NOZORDER | SWP_NOACTIVATE } else { SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE };
            SetWindowPos(hwnd, None, x, y, w, h_px, flags)?;
            return Ok(if resizable { format!("snapped {side}") } else { format!("moved {side} (fixed-size dialog)") });
        }
        let (was_min, was_max) = (IsIconic(hwnd).as_bool(), IsZoomed(hwnd).as_bool());
        let done = match action {
            "minimize" => {
                let _ = ShowWindowAsync(hwnd, SW_MINIMIZE);
                if was_min { "was already minimized" } else { "minimized" }
            }
            "maximize" => {
                let _ = ShowWindowAsync(hwnd, SW_MAXIMIZE);
                if was_max { "was already maximized" } else { "maximized" }
            }
            "restore" => {
                let _ = ShowWindowAsync(hwnd, SW_RESTORE);
                "restored"
            }
            "close" => {
                PostMessageW(Some(hwnd), WM_CLOSE, Default::default(), Default::default())?;
                "asked to close (the app may ask to save first)"
            }
            other => anyhow::bail!("unknown window action {other}"),
        };
        // Poll until the state actually changes (fast windows finish in ~25 ms).
        let mut ok = action == "close";
        if ok {
            std::thread::sleep(std::time::Duration::from_millis(50));
        } else {
            let start = std::time::Instant::now();
            loop {
                ok = match action {
                    "minimize" => IsIconic(hwnd).as_bool(),
                    "maximize" => IsZoomed(hwnd).as_bool(),
                    "restore" => !IsIconic(hwnd).as_bool(),
                    _ => true,
                };
                if ok || start.elapsed() >= std::time::Duration::from_millis(250) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
        }
        if !ok {
            anyhow::bail!("the window did not {action} (the app may block it)");
        }
        Ok(done.to_string())
    }
}
