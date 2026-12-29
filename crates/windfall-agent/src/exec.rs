//! Execute one gated command in the current mode.

use anyhow::{anyhow, bail, Result};
use std::time::Duration;
use windfall_core::command::{Button, Command, Target};
use windfall_core::{Element, Mapping, Mode, Rect};
use windfall_win::overlay::{self, Shape};
use windfall_win::uia::{self, Action};
use windfall_win::{background, hooks, input, launch, winlist, WindowInfo};

/// Everything a command needs from its turn.
pub struct TurnCtx<'a> {
    pub mode: Mode,
    pub map: &'a Mapping,
    pub elements: &'a [Element],
    pub target: Option<&'a WindowInfo>,
}

fn element<'a>(cx: &'a TurnCtx, id: u32) -> Result<&'a Element> {
    cx.elements.iter().find(|e| e.id == id).ok_or_else(|| anyhow!("no element #{id} in this turn's list"))
}

/// Physical point for a target.
pub fn point(cx: &TurnCtx, t: &Target) -> Result<(i32, i32)> {
    match t {
        // Some models fall back to the 0-1000 scale they were trained on.
        Target::Point(x, y) => cx.map.to_screen(*x, *y).map_err(|e| {
            anyhow!("{e}. X Y are pixels of the screenshot (X 0-{}, Y 0-{}), not a 0-1000 scale: convert and try again", cx.map.image_w - 1, cx.map.image_h - 1)
        }),
        Target::Element(id) => Ok(element(cx, *id)?.rect.center()),
    }
}

fn mark(x: i32, y: i32, label: &str) {
    overlay::show(Shape::Marker { x, y, label: label.to_string(), warn: false }, Some(Duration::from_millis(1400)));
}

fn target_ok(cx: &TurnCtx) -> Result<()> {
    if let Some(t) = cx.target {
        if t.is_windfall() {
            bail!("refusing to act on Windfall's own window");
        }
        if winlist::is_elevated(t.pid) && !winlist::self_elevated() {
            bail!("elevated_target: {} runs as administrator; Windows blocks input from a normal app. Ask the user, or start Windfall as administrator", t.exe);
        }
    }
    Ok(())
}

/// Drive mode only (real input lands on whatever is on top): if Windfall's
/// own panel covers the point, minimize it first; never click Windfall itself.
fn make_way(x: i32, y: i32) -> Result<()> {
    for _ in 0..2 {
        match winlist::root_at(x, y) {
            Some(w) if w.is_windfall() && w.title == "Windfall" => {
                let _ = winlist::set_window_state(w.hwnd, "minimize");
            }
            Some(w) if w.is_windfall() => bail!("that point is on Windfall's own window"),
            _ => return Ok(()),
        }
    }
    Ok(())
}

/// NOCA-style state-binding check for Drive-mode point actions: refuse a
/// blind click if a different app popped up over `(x, y)` since the last
/// observation (prevents clicking the wrong app or a newly appeared dialog).
fn is_stale_point_target(expected: Option<&WindowInfo>, actual: Option<&WindowInfo>) -> Option<String> {
    let exp = expected?;
    let act = actual?;
    if act.hwnd == exp.hwnd || winlist::belongs(act.hwnd, exp.hwnd) || winlist::belongs(exp.hwnd, act.hwnd) || act.is_windfall() || exp.is_windfall() {
        return None;
    }
    // Taskbar / Start / desktop shell popups are often owned by explorer.exe.
    if act.exe.eq_ignore_ascii_case("explorer.exe") || exp.exe.eq_ignore_ascii_case("explorer.exe") {
        return None;
    }
    // Same-monitor floating tooltips/menus without a title are allowed.
    if winlist::is_floating(act) && act.title.trim().is_empty() {
        return None;
    }
    let title: String = act.title.chars().take(48).collect();
    Some(format!(
        "stale_target: window at that point changed from {} to {} \"{title}\" since the last observe — call windfall_observe or switch first",
        exp.exe, act.exe
    ))
}

fn check_point_fresh(x: i32, y: i32, expected: Option<&WindowInfo>) -> Result<()> {
    let actual = winlist::root_at(x, y);
    if let Some(msg) = is_stale_point_target(expected, actual.as_ref()) {
        bail!("{msg}");
    }
    Ok(())
}

/// Run a command that changes something. Returns a short result.
pub fn execute(cmd: &Command, cx: &TurnCtx) -> Result<String> {
    let label = cmd.to_string();
    // Dry-run and Guide: show, never act.
    if !cx.mode.acts() {
        if let Ok((x, y)) = match cmd {
            Command::Click { at, .. } => point(cx, at),
            Command::PressElement { id } | Command::Focus { id } | Command::Type { target: Some(id), .. } => {
                point(cx, &Target::Element(*id))
            }
            Command::Move { x, y } | Command::Scroll { x, y, .. } | Command::Drag { x1: x, y1: y, .. } => {
                cx.map.to_screen(*x, *y).map_err(|e| anyhow!("{e}"))
            }
            _ => Err(anyhow!("")),
        } {
            mark(x, y, &label);
        }
        return Ok("planned (dry-run)".into());
    }
    // Commands that switch apps, launch something, or release held keys must
    // still work even when the current foreground window is elevated.
    if !matches!(cmd, Command::Switch { .. } | Command::Open { .. } | Command::Reveal { .. } | Command::Release { .. } | Command::Volume { .. }) {
        target_ok(cx)?;
    }
    let drive = cx.mode == Mode::Drive;
    // The exact window: its process may run other windows of the same app.
    let win = cx.target.map(|t| t.hwnd).unwrap_or(0);
    let user = if drive { None } else { crate::focus::user_window() };
    // Opening or restoring a window may show it; pressing and typing may not.
    let shows = matches!(cmd, Command::Open { .. } | Command::Reveal { .. } | Command::Switch { .. } | Command::Window { .. });
    let keep_front = if drive || shows { user.clone() } else { crate::focus::other_front(win) };
    crate::focus::acting();
    if drive {
        hooks::set_watch(true);
    }
    let mut opened = None;
    let r = (|| -> Result<String> {
        match cmd {
            Command::Click { at: Target::Element(id), button: Button::Left, count: 1 } if !drive => {
                uia::act(*id, Action::Press, "")
            }
            Command::Click { at, button, count } => {
                let (x, y) = point(cx, at)?;
                if drive {
                    make_way(x, y)?;
                    if matches!(at, Target::Point(..)) {
                        check_point_fresh(x, y, cx.target)?;
                    }
                }
                mark(x, y, &label);
                if drive {
                    input::click(x, y, *button, *count)?;
                    return Ok("ok".into());
                }
                // Background: press the control under the point through UI
                // Automation (many apps ignore posted mouse clicks), looking
                // through Windfall's own panel. Posted clicks are the fallback.
                if *button == Button::Left && *count == 1 {
                    if let Some((child, _)) = winlist::within(win, x, y) {
                        match uia::press_at(x, y, child.0 as isize, win) {
                            Ok(r) => return Ok(r),
                            Err(e) if e.to_string().contains("password") => return Err(e),
                            Err(_) => {}
                        }
                    }
                }
                background::click(x, y, *button, *count, win)?;
                Ok("click message sent (no pressable control there to confirm; look again)".into())
            }
            Command::Move { x, y } => {
                let (x, y) = cx.map.to_screen(*x, *y).map_err(|e| anyhow!("{e}"))?;
                mark(x, y, &label);
                if drive {
                    input::move_to(x, y)?;
                }
                Ok("ok".into())
            }
            Command::Drag { x1, y1, x2, y2 } => {
                let (ax, ay) = cx.map.to_screen(*x1, *y1).map_err(|e| anyhow!("{e}"))?;
                let (bx, by) = cx.map.to_screen(*x2, *y2).map_err(|e| anyhow!("{e}"))?;
                if drive {
                    make_way(ax, ay)?;
                    check_point_fresh(ax, ay, cx.target)?;
                }
                if !drive {
                    bail!("drag needs Drive mode");
                }
                let area = Rect::new(ax.min(bx) - 6, ay.min(by) - 6, (ax - bx).abs() + 12, (ay - by).abs() + 12);
                let before = windfall_win::capture::capture(area).ok();
                input::drag(ax, ay, bx, by)?;
                let start = std::time::Instant::now();
                // A stroke, a selection, a slider: each leaves a mark on its path.
                while let Some(b) = &before {
                    match windfall_win::capture::capture(area) {
                        Ok(a) if a.rgba == b.rgba => {}
                        _ => break,
                    }
                    if start.elapsed() > Duration::from_millis(350) {
                        bail!("nothing changed on screen between those points; look where the canvas or handle really is, and that the right tool is selected");
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                overlay::show(Shape::Arrow { x1: ax, y1: ay, x2: bx, y2: by, label: "drag".into() }, Some(Duration::from_millis(700)));
                Ok("ok".into())
            }
            Command::Scroll { x, y, dir, notches } => {
                let (x, y) = cx.map.to_screen(*x, *y).map_err(|e| anyhow!("{e}"))?;
                if drive {
                    make_way(x, y)?;
                    input::scroll(x, y, *dir, *notches)?;
                    return Ok("ok".into());
                }
                // Background: the app's own scroll control first (Chromium,
                // Explorer and Office ignore posted wheel messages), checked.
                let d = match dir {
                    windfall_core::command::ScrollDir::Up => 0,
                    windfall_core::command::ScrollDir::Down => 1,
                    windfall_core::command::ScrollDir::Left => 2,
                    windfall_core::command::ScrollDir::Right => 3,
                };
                match scroll_in(win, x, y, d, *notches) {
                    Ok(r) => Ok(r),
                    Err(e) if e.to_string().contains("did not change") => {
                        Err(anyhow!("the app did not scroll there; try scrolling over the main content, or Drive mode"))
                    }
                    Err(_) => {
                        background::scroll(x, y, *dir, *notches, win)?;
                        Ok("wheel message sent (this app has no scroll control to confirm; look again)".into())
                    }
                }
            }
            Command::Switch { name } => switch_to(name, cx.target, drive),
            Command::Volume { action } => windfall_win::volume::set(action),
            Command::Window { action } => {
                let t = cx.target.ok_or_else(|| anyhow!("no target window"))?;
                winlist::set_window_state(t.hwnd, action)
            }
            Command::Type { target: Some(id), text } => {
                let el = element(cx, *id)?;
                if el.password {
                    bail!("Windfall does not fill password fields by element; the user types passwords");
                }
                let (x, y) = el.rect.center();
                mark(x, y, &label);
                if el.patterns.iter().any(|p| p == "value") {
                    // A final \n means Enter: as part of the value it does nothing.
                    let line = text.trim_end_matches(['\n', '\r']);
                    let enter = line.len() < text.len() && !line.contains('\n');
                    let r = uia::act(*id, Action::SetValue, if enter { line } else { text })?;
                    if r.starts_with("value set") {
                        if enter {
                            let key = [windfall_core::command::Key("enter".into())];
                            match cx.target {
                                Some(t) if !drive => press_in(t, &key, Some(*id))?,
                                _ => input::press(&key).map(|_| String::new())?,
                            };
                            return Ok("value set, Enter sent".into());
                        }
                        return Ok(r);
                    }
                } else if drive {
                    make_way(x, y)?;
                    input::click(x, y, Button::Left, 1)?;
                    std::thread::sleep(Duration::from_millis(60));
                } else {
                    uia::act(*id, Action::Focus, "")?;
                }
                type_plain(text, drive, cx.target)
            }
            Command::Type { target: None, text } => type_plain(text, drive, cx.target),
            Command::Press { keys } => {
                // Media and shell keys belong to Windows, not to an app window:
                // posting them to the target does nothing, so send them for real.
                let combo = windfall_win::shortcut::canon(keys);
                let global = matches!(
                    combo.as_str(),
                    "volumeup" | "volumedown" | "volumemute" | "playpause" | "nexttrack" | "prevtrack" | "win" | "win+d" | "win+tab"
                        | "ctrl+win+d" | "ctrl+win+left" | "ctrl+win+right" | "ctrl+win+f4" | "shift+win+s"
                );
                if !drive && matches!(combo.as_str(), "alt+tab" | "alt+shift+tab") {
                    // Posted to an app it does nothing: do what it means.
                    return switch_to("", cx.target, drive);
                }
                if combo == "win+tab" {
                    return task_view(keys);
                }
                if drive || global {
                    input::press(keys)?;
                    if combo.starts_with("ctrl+win+") {
                        // Another desktop is showing: act in what is there now.
                        crate::observe::pin(None);
                        std::thread::sleep(Duration::from_millis(350));
                        return Ok(match combo.as_str() {
                            "ctrl+win+d" => "made a new desktop and switched to it",
                            "ctrl+win+f4" => "closed this desktop; its windows moved to the one beside it",
                            "ctrl+win+left" => "went one desktop to the left, if there is one",
                            "ctrl+win+right" => "went one desktop to the right, if there is one",
                            _ => "ok",
                        }
                        .into());
                    }
                    Ok("ok".into())
                } else {
                    let t = cx.target.ok_or_else(|| anyhow!("no target window"))?;
                    // Page keys: scroll the window's content through UI Automation
                    // (Chromium and Office ignore posted keys), checked like `scroll`.
                    let page = match keys.iter().map(|k| k.as_str()).collect::<Vec<_>>().as_slice() {
                        ["pagedown"] => Some(1u8),
                        ["pageup"] => Some(0u8),
                        _ => None,
                    };
                    if let Some(dir) = page {
                        // The centre may be a divider (split views): try the halves too.
                        let (x, y) = t.rect.center();
                        for px in [x, x - t.rect.w / 4, x + t.rect.w / 4] {
                            if let Ok(r) = scroll_in(win, px, y, dir, 6) {
                                return Ok(r);
                            }
                        }
                    }
                    press_in(t, keys, None)
                }
            }
            Command::PressElement { id } => {
                let el = element(cx, *id)?;
                let (x, y) = el.rect.center();
                mark(x, y, &label);
                match uia::act(*id, Action::Press, "") {
                    Ok(r) => Ok(r),
                    Err(e)
                        if drive
                            && !e.to_string().starts_with("stale_target")
                            && !e.to_string().contains("disabled")
                            && !e.to_string().contains("password") =>
                    {
                        make_way(x, y)?;
                        input::click(x, y, Button::Left, 1)?;
                        Ok("clicked (no UIA action)".into())
                    }
                    Err(e) => Err(e),
                }
            }
            Command::Focus { id } => uia::act(*id, Action::Focus, ""),
            Command::Hold { key } => {
                if !drive {
                    bail!("hold needs Drive mode");
                }
                input::hold(key)?;
                Ok("held".into())
            }
            Command::Release { key } => {
                match key {
                    Some(k) => input::release(k)?,
                    None => {
                        input::release_all();
                    }
                }
                Ok("released".into())
            }
            Command::Open { name } => {
                // Someone is typing in another window: open behind it.
                let o = if user.is_some() { launch::open_behind(name)? } else { launch::open(name)? };
                Ok(match o.window {
                    Some(w) => {
                        // Later actions go to this window, whatever floats above it.
                        crate::observe::pin(Some(w.hwnd));
                        crate::focus::use_window(&w);
                        opened = Some(w.hwnd);
                        format!("opened {}: window \"{}\" is showing", o.what, w.title.chars().take(60).collect::<String>())
                    }
                    None => format!("opened {}", o.what),
                })
            }
            Command::Reveal { path } => launch::reveal(path),
            Command::Attach { path } => {
                let t = cx.target.ok_or_else(|| anyhow!("no target window"))?;
                windfall_win::attach::attach(path, t)
            }
            other => bail!("{} is not an action", other.verb()),
        }
    })();
    if drive {
        hooks::set_watch(false);
    }
    crate::focus::give_back(keep_front, opened.or(cx.target.map(|t| t.hwnd)));
    r
}

/// Send keys to a window that may be behind others. Chromium windows (browsers,
/// Electron apps) drop keys while they are inactive, so such a window gets the
/// focus for a moment, in a pause of the user's typing; `execute` then hands
/// the focus back.
fn press_in(t: &WindowInfo, keys: &[windfall_core::command::Key], field: Option<u32>) -> Result<String> {
    let behind = !winlist::foreground().is_some_and(|f| winlist::belongs(f.hwnd, t.hwnd));
    if !(behind && t.class.starts_with("Chrome_WidgetWin")) {
        return background::press(t.handle(), keys);
    }
    let start = std::time::Instant::now();
    while winlist::tick().wrapping_sub(winlist::last_input()) < 350 && start.elapsed() < Duration::from_millis(1500) {
        if hooks::stop_requested() {
            bail!("stopped by the user (Esc twice)");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if !winlist::activate(t.handle()) {
        bail!("Windows did not let this window take the key; press its button instead");
    }
    std::thread::sleep(Duration::from_millis(60));
    if let Some(id) = field {
        let _ = uia::act(id, Action::Focus, "");
    }
    let r = background::press(t.handle(), keys);
    std::thread::sleep(Duration::from_millis(90));
    r
}

fn scroll_in(win: isize, x: i32, y: i32, dir: u8, notches: u8) -> Result<String> {
    let (child, _) = winlist::within(win, x, y).ok_or_else(|| anyhow!("that point is outside the window in use"))?;
    uia::scroll_at(x, y, dir, notches, child.0 as isize, win)
}

/// Bring a window to the front by app or title (no keys: Background mode
/// cannot send Alt+Tab), and keep acting in it even if a floating window
/// such as a Meet call takes the foreground.
/// Open Task View and see that it came. The keys toggle it, so asking twice
/// must not close it again.
fn task_view(keys: &[windfall_core::command::Key]) -> Result<String> {
    let showing = || winlist::foreground().is_some_and(|w| w.class == "XamlExplorerHostIslandWindow" || w.class == "MultitaskingViewFrame");
    crate::observe::pin(None);
    if showing() {
        return Ok("Task View is already showing".into());
    }
    input::press(keys)?;
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_millis(2500) {
        if showing() {
            return Ok("Task View is showing every open window".into());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    bail!("Task View did not open")
}

fn switch_to(name: &str, current: Option<&WindowInfo>, drive: bool) -> Result<String> {
    let mut same = Vec::new();
    let w = if name.trim().is_empty() {
        winlist::app_windows()
            .into_iter()
            .find(|w| current.map_or(true, |c| c.hwnd != w.hwnd) && !winlist::is_floating(w))
            .ok_or_else(|| anyhow!("there is no other window to switch to"))?
    } else {
        same = winlist::find_windows(name);
        match same.first().cloned() {
            Some(w) => w,
            None => {
                let open: Vec<String> = winlist::app_windows()
                    .iter()
                    .take(8)
                    .map(|w| format!("W{} {} \"{}\"", winlist::number(w), w.exe.trim_end_matches(".exe"), w.title.chars().take(40).collect::<String>()))
                    .collect();
                bail!("no open window matches \"{name}\". Open windows: {}. Use open \"{name}\" to start it", open.join("; "));
            }
        }
    };
    if w.is_windfall() {
        bail!("that is Windfall's own window");
    }
    if winlist::is_minimized(&w) {
        let _ = winlist::set_window_state(w.hwnd, "restore");
    }
    let user_busy_elsewhere = !drive && winlist::foreground().is_some_and(|f| !f.is_windfall() && f.hwnd != w.hwnd);
    let front = if user_busy_elsewhere {
        false
    } else {
        let activated = winlist::activate(w.handle());
        let wait_start = std::time::Instant::now();
        while wait_start.elapsed() < Duration::from_millis(200) {
            if winlist::foreground().is_some_and(|f| f.hwnd == w.hwnd) {
                break;
            }
            std::thread::sleep(Duration::from_millis(3));
        }
        activated
    };
    crate::observe::pin(Some(w.hwnd));
    crate::focus::use_window(&w);
    // The name may be a tab of this window rather than the window itself
    // ("New tab - Personal - Microsoft Edge" while another tab is shown).
    let tab = tab_part(name, &w.title).map(|t| select_tab(&w, &t));
    let title: String = w.title.chars().take(60).collect();
    let mut out = if front {
        format!("switched to {} \"{title}\"", w.exe)
    } else {
        format!("acting in {} \"{title}\" (Windows kept another window in front; actions still go to it)", w.exe)
    };
    match tab {
        Some(Ok(t)) => out.push_str(&format!("; selected tab \"{t}\"")),
        Some(Err(e)) => out.push_str(&format!("; {e}")),
        None => {}
    }
    // Several copies fit the name: say which one this is and how to pick another.
    if same.len() > 1 {
        let others: Vec<String> = same.iter().skip(1).take(4).map(|o| format!("W{} \"{}\"", winlist::number(o), o.title.chars().take(40).collect::<String>())).collect();
        out.push_str(&format!("; {} windows fit that name, this is W{}; the others: {}", same.len(), winlist::number(&w), others.join(", ")));
    }
    Ok(out)
}

/// The leading part of `name` that the window's title lacks: the tab to pick.
pub fn tab_part(name: &str, title: &str) -> Option<String> {
    let (n, t) = (winlist::norm_title(name), winlist::norm_title(title));
    if n.is_empty() || t.contains(&n) {
        return None;
    }
    let parts: Vec<&str> = n.split(" - ").collect();
    // Only when the rest of the name is this window ("… - Personal - Microsoft Edge").
    (1..parts.len()).find(|&i| t.contains(&parts[i..].join(" - "))).map(|i| parts[..i].join(" - ")).filter(|p| !p.trim().is_empty())
}

/// Select a tab by name through UI Automation (no keys, no pointer).
fn select_tab(w: &WindowInfo, tab: &str) -> Result<String> {
    let (id, name) = find_tab(w, tab)?;
    uia::act(id, Action::Press, "")?;
    std::thread::sleep(Duration::from_millis(250));
    Ok(name)
}

/// The tab element named `tab` in the window (reads only).
pub fn find_tab(w: &WindowInfo, tab: &str) -> Result<(u32, String)> {
    let els = uia::snapshot(w.hwnd, 800)?;
    let want = winlist::norm_title(tab);
    let tabs: Vec<&Element> = els.iter().filter(|e| e.role == "tab").collect();
    let pick = tabs
        .iter()
        .find(|e| winlist::norm_title(&e.name) == want)
        .or_else(|| tabs.iter().find(|e| winlist::norm_title(&e.name).starts_with(&want)))
        .or_else(|| tabs.iter().find(|e| winlist::norm_title(&e.name).contains(&want)))
        .ok_or_else(|| {
            let names: Vec<String> = tabs.iter().take(12).map(|e| format!("\"{}\"", e.name.chars().take(40).collect::<String>())).collect();
            anyhow!("no tab named \"{tab}\" in this window; its tabs: {}", names.join(", "))
        })?;
    Ok((pick.id, pick.name.chars().take(60).collect()))
}

#[cfg(test)]
mod tests {
    use super::tab_part;

    #[test]
    fn tab_part_finds_the_tab_of_a_browser_window() {
        let title = "CodeQuest and 9 more pages - Personal - Microsoft\u{200b} Edge";
        assert_eq!(tab_part("New tab - Personal - Microsoft Edge", title).as_deref(), Some("new tab"));
        assert_eq!(tab_part("CodeQuest and 9 more pages - Personal - Microsoft Edge", title), None);
        assert_eq!(tab_part("chrome", title), None);
        assert_eq!(tab_part("Assignment1.ipynb - Colab - Google Chrome", title), None);
    }

    #[test]
    fn stale_point_target_blocks_unexpected_app_swap() {
        use super::is_stale_point_target;
        use windfall_core::Rect;
        use windfall_win::WindowInfo;
        let win = |pid: u32, exe: &str, title: &str| WindowInfo {
            hwnd: pid as isize,
            pid,
            exe: exe.into(),
            title: title.into(),
            class: String::new(),
            rect: Rect::new(0, 0, 800, 600),
        };
        let paint = win(100, "mspaint.exe", "Untitled - Paint");
        let chrome = win(200, "chrome.exe", "Inbox - Chrome");
        let explorer = win(300, "explorer.exe", "Taskbar");
        assert!(is_stale_point_target(Some(&paint), Some(&paint)).is_none());
        assert!(is_stale_point_target(Some(&paint), Some(&explorer)).is_none());
        let err = is_stale_point_target(Some(&paint), Some(&chrome)).expect("must reject different app");
        assert!(err.contains("stale_target"));
        assert!(err.contains("chrome.exe"));
        // Another window of the same app (one process) is not the target either.
        let other = WindowInfo { hwnd: 999, ..chrome.clone() };
        assert!(is_stale_point_target(Some(&chrome), Some(&other)).is_some());
    }
}

/// Long text goes through the clipboard (restored afterwards) in Drive mode.
fn type_plain(text: &str, drive: bool, target: Option<&WindowInfo>) -> Result<String> {
    if drive {
        let by_key = target.is_some_and(|t| t.exe == "blender.exe");
        if text.chars().count() > 400 && !text.contains('\n') && !by_key {
            let saved = windfall_win::clipboard::get_text();
            windfall_win::clipboard::set_text(text)?;
            input::press(&windfall_core::command::parse_combo("ctrl+v").map_err(|e| anyhow!(e))?)?;
            std::thread::sleep(Duration::from_millis(250));
            if let Some(s) = saved {
                let _ = windfall_win::clipboard::set_text(&s);
            }
            return Ok("pasted".into());
        }
        // Typed text shows somewhere in the window; if not, no field had the focus.
        let area = target.map(|t| t.rect).filter(|r| !r.is_empty() && text.trim().chars().count() > 2);
        let before = area.and_then(|r| windfall_win::capture::capture(r).ok());
        if by_key { input::type_keys(text)? } else { input::type_text(text)? };
        if let (Some(r), Some(b)) = (area, before) {
            let start = std::time::Instant::now();
            while windfall_win::capture::capture(r).is_ok_and(|a| a.rgba == b.rgba) {
                if start.elapsed() > Duration::from_millis(700) {
                    bail!("nothing changed on screen while typing, so no text field had the focus; click into the right one first");
                }
                std::thread::sleep(Duration::from_millis(40));
            }
        }
    } else {
        let t = target.ok_or_else(|| anyhow!("no target window"))?;
        background::type_text(t.handle(), text)?;
    }
    Ok("ok".into())
}

/// Guide drawings (all modes may draw).
pub fn draw(cmd: &Command, cx: &TurnCtx) -> Result<String> {
    // A box outside the screenshot would draw nothing at all.
    let area = |x: &i32, y: &i32, w: &i32, h: &i32| -> Result<Rect> {
        let r = cx.map.to_screen_rect(&Rect::new(*x, *y, *w, *h));
        if r.is_empty() {
            bail!("out_of_frame: {x},{y} {w}x{h} is outside the {}x{} screenshot", cx.map.image_w, cx.map.image_h);
        }
        Ok(r)
    };
    // Around an element, the drawing is where the element is.
    let mut at_point = cx.map.source.center();
    match cmd {
        Command::Point { at, label } => {
            let (x, y) = point(cx, at)?;
            at_point = (x, y);
            overlay::show(Shape::Marker { x, y, label: label.clone(), warn: false }, Some(Duration::from_secs(12)));
        }
        Command::Box { x, y, w, h, label } => {
            let r = area(x, y, w, h)?;
            overlay::show(Shape::Box { rect: r, label: label.clone() }, Some(Duration::from_secs(12)));
        }
        Command::Arrow { x1, y1, x2, y2, label } => {
            let (ax, ay) = cx.map.to_screen(*x1, *y1).map_err(|e| anyhow!("{e}"))?;
            let (bx, by) = cx.map.to_screen(*x2, *y2).map_err(|e| anyhow!("{e}"))?;
            overlay::show(Shape::Arrow { x1: ax, y1: ay, x2: bx, y2: by, label: label.clone() }, Some(Duration::from_secs(12)));
        }
        Command::Circle { at, r, label } => {
            let rect = match (at, r) {
                // Around an element: a circle just outside its bounds.
                (Target::Element(id), _) => {
                    let e = element(cx, *id)?.rect;
                    let (x, y) = e.center();
                    let rad = (((e.w * e.w + e.h * e.h) as f64).sqrt() / 2.0) as i32 + 6;
                    Rect::new(x - rad, y - rad, rad * 2, rad * 2)
                }
                (Target::Point(..), r) => {
                    let (x, y) = point(cx, at)?;
                    // The radius is in screenshot pixels, like the centre.
                    let rad = ((r.unwrap_or(40) as f64) * cx.map.scale_x()).round().max(4.0) as i32;
                    Rect::new(x - rad, y - rad, rad * 2, rad * 2)
                }
            };
            at_point = rect.center();
            overlay::show(Shape::Ellipse { rect, label: label.clone() }, Some(Duration::from_secs(12)));
        }
        Command::Ellipse { x, y, w, h, label } => {
            let r = area(x, y, w, h)?;
            overlay::show(Shape::Ellipse { rect: r, label: label.clone() }, Some(Duration::from_secs(12)));
        }
        Command::Draw { points, label } => {
            let pts = points
                .iter()
                .map(|&(x, y)| cx.map.to_screen(x, y).map_err(|e| anyhow!("{e}")))
                .collect::<Result<Vec<_>>>()?;
            overlay::show(Shape::Path { points: pts, label: label.clone() }, Some(Duration::from_secs(12)));
        }
        Command::Clear => {
            overlay::clear();
            return Ok("cleared".into());
        }
        _ => {}
    }
    Ok(format!("shown on display {}", windfall_win::capture::monitor_at(at_point.0, at_point.1).index))
}
