//! What Windfall learns and keeps on this PC (never uploaded):
//!
//! * **App maps** — `windfall explore` walks an app's UI Automation tree
//!   (and, when asked, opens its tabs and menu-bar menus, read-only) and saves
//!   which buttons, menus, settings and fields exist where. Later tasks in that
//!   app get a short summary, so the model knows "Settings ▸ Privacy ▸ Camera"
//!   exists before it starts clicking around.
//! * **Recipes** — after a task finishes, the successful action lines are saved
//!   with the element names they touched. A later, similar task gets the
//!   recipe as a hint (a few dozen tokens instead of several exploratory turns).
//!
//! Both are plain JSON under %LOCALAPPDATA%\Windfall\data\. Passwords and
//! field values are never stored; names are sanitised.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;
use windfall_core::{config::data_dir, elements::sanitize, Element};
use windfall_win::{uia, winlist, WindowInfo};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AppMap {
    pub exe: String,
    pub title: String,
    pub explored: String,
    /// Section ("main", "tab: General", "menu: File") → controls as `role "name"`.
    pub sections: BTreeMap<String, Vec<String>>,
}

fn safe_file(exe: &str) -> String {
    exe.trim_end_matches(".exe").chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c.to_ascii_lowercase() } else { '_' }).collect()
}

fn apps_dir() -> PathBuf {
    data_dir().join("apps")
}

fn recipes_path() -> PathBuf {
    data_dir().join("recipes.jsonl")
}

impl AppMap {
    pub fn path(exe: &str) -> PathBuf {
        apps_dir().join(format!("{}.json", safe_file(exe)))
    }

    pub fn load(exe: &str) -> Option<AppMap> {
        if exe.is_empty() {
            return None;
        }
        let mut m: AppMap = serde_json::from_slice(&std::fs::read(Self::path(exe)).ok()?).ok()?;
        // Maps from before: drop what is no longer kept.
        let browser = is_browser(&m.exe);
        for items in m.sections.values_mut() {
            for i in items.iter_mut() {
                *i = i.trim_end_matches(" off").to_string();
            }
            items.retain(|i| i.contains(" = ") || i.split_once(' ').is_none_or(|(role, name)| worth_keeping(role, name.trim_matches('"')) && (!browser || browser_button(name.trim_matches('"')))));
        }
        m.sections.retain(|_, v| !v.is_empty());
        Some(m)
    }

    pub fn save(&self) -> Result<PathBuf> {
        std::fs::create_dir_all(apps_dir())?;
        let p = Self::path(&self.exe);
        let tmp = unique_tmp(&p);
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, &p)?;
        Ok(p)
    }

    pub fn count(&self) -> usize {
        self.sections.values().map(Vec::len).sum()
    }

    /// Add what an earlier visit found: a quick look never forgets the menus
    /// and tabs a thorough one opened.
    pub fn merge(&mut self, old: AppMap) {
        for (k, v) in old.sections {
            // Menus list most shortcuts, and only a thorough visit opens them.
            if k == "shortcuts" {
                let now = self.sections.entry(k).or_default();
                now.extend(v);
                now.sort();
                now.dedup();
            } else {
                self.sections.entry(k).or_insert(v);
            }
        }
    }

    /// What was learned, in a sentence for people.
    pub fn report(&self, new: usize) -> String {
        let name = app_name(&self.title, &self.exe);
        let n = |p: &str| self.sections.keys().filter(|k| k.starts_with(p)).count();
        let keys = self.sections.get("shortcuts").map_or(0, Vec::len);
        let plural = |n: usize, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
        let controls = self.count() - keys;
        let mut parts = vec![plural(controls, "control")];
        for (n, w) in [(n("menu: "), "menu"), (n("tab: "), "tab"), (keys, "shortcut")] {
            if n > 0 {
                parts.push(plural(n, w));
            }
        }
        let mut s = format!("Learned {name}: {}", parts.join(", "));
        s.push_str(&if new == 0 { ". Nothing new since last time.".to_string() } else { format!(" ({new} new). Tasks there start knowing where these are.") });
        if self.sections.contains_key("ocr") {
            s.push_str(" This app draws its own controls, so Windfall read their labels from the screen; clicks there are less exact.");
        }
        if is_browser(&self.exe) {
            s.push_str(" This covers the browser itself; web pages are read fresh each time and not saved.");
        }
        s
    }

    /// A compact summary for the prompt, at most `budget` characters. What
    /// the task mentions comes first, then what the screen does not show by
    /// itself (shortcuts, menus, tabs), then the main window.
    pub fn summary(&self, task: &str, budget: usize) -> String {
        let mut s = format!("Known layout of {} (explored earlier): ", self.exe);
        let want: Vec<String> = content_words(task).into_iter().filter(|w| w.len() > 2).collect();
        let named = |i: &str| content_words(i).iter().any(|w| want.contains(w));
        let mut order: Vec<(String, Vec<&String>)> = Vec::new();
        let hits: Vec<String> = self.sections.iter().flat_map(|(k, v)| v.iter().filter(|i| named(i)).map(move |i| format!("{i} in {k}"))).take(12).collect();
        if !hits.is_empty() {
            order.push(("for this task".into(), hits.iter().collect()));
        }
        let rank = |k: &str| match k {
            "shortcuts" => 0,
            "main" => 3,
            "ocr" => 2,
            _ => 1,
        };
        let mut keys: Vec<&String> = self.sections.keys().collect();
        keys.sort_by_key(|k| rank(k));
        order.extend(keys.into_iter().map(|k| (k.clone(), self.sections[k].iter().collect())));
        for (section, useful) in &order {
            if useful.is_empty() {
                continue;
            }
            let part = format!("[{section}] {}; ", useful.iter().map(|i| i.as_str()).collect::<Vec<_>>().join(", "));
            if s.len() + part.len() > budget {
                let room = budget.saturating_sub(s.len());
                if room > 40 {
                    let cut: String = part.chars().take(room - 1).collect();
                    s.push_str(&cut);
                    s.push('…');
                }
                break;
            }
            s.push_str(&part);
        }
        s.trim_end().to_string()
    }
}

const BROWSERS: &[&str] = &["chrome.exe", "msedge.exe", "firefox.exe", "brave.exe", "opera.exe", "vivaldi.exe"];

fn is_browser(exe: &str) -> bool {
    BROWSERS.iter().any(|b| b.eq_ignore_ascii_case(exe))
}

/// A browser's bar also shows the profile's name, bookmarks and tab groups:
/// only the buttons every browser has are kept.
fn browser_button(name: &str) -> bool {
    const KNOWN: &[&str] = &[
        "back", "forward", "reload", "refresh", "home", "address and search bar", "search or enter address", "view site information", "bookmark this tab",
        "add this page to favorites", "extensions", "tab search", "search tabs", "new tab", "downloads", "history", "favorites", "collections", "split screen",
        "open tab in split view", "settings and more", "side panel", "chrome", "find", "copilot", "tab groups", "read aloud", "translate",
    ];
    let n = name.to_lowercase();
    KNOWN.iter().any(|k| n == *k || n.strip_prefix(k).is_some_and(|r| r.starts_with(" (")))
}

/// Tabs here are the user's documents, folders or pages, not parts of the app:
/// exploring never switches them.
fn tabs_are_documents(exe: &str) -> bool {
    is_browser(exe) || ["explorer.exe", "notepad.exe", "windowsterminal.exe", "code.exe", "cursor.exe"].iter().any(|b| b.eq_ignore_ascii_case(exe))
}

/// "Untitled - Paint" → "Paint"; the exe's name when the title does not help.
pub fn app_name(title: &str, exe: &str) -> String {
    let last = title.rsplit(['-', '\u{2013}', '\u{2014}', '|']).next().unwrap_or("").trim();
    let stem = exe.trim_end_matches(".exe");
    // Trust it only when it looks like a name: short, no path, no file.
    if (2..=28).contains(&last.chars().count()) && !last.contains(['\\', '/', ':', '[', '.']) && last.split_whitespace().count() <= 3 {
        last.to_string()
    } else {
        let mut c = stem.chars();
        c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
    }
}

/// Controls that say where things are. Labels, containers and the user's own
/// files are not part of an app's layout.
fn worth_keeping(role: &str, name: &str) -> bool {
    if matches!(role, "text" | "img" | "pane" | "group" | "doc" | "list" | "tree" | "table" | "sep" | "win") {
        return false;
    }
    let is_file = name.rsplit_once('.').is_some_and(|(stem, ext)| !stem.ends_with(' ') && (1..=6).contains(&ext.len()) && ext.chars().all(|c| c.is_ascii_alphanumeric()) && ext.chars().any(|c| c.is_ascii_alphabetic()));
    !(is_file && matches!(role, "item" | "row" | "node" | "tab" | "edit"))
        && !matches!(name, "Minimize" | "Restore" | "Maximize" | "Close" | "System" | "Vertical Small Decrease" | "Vertical Large Decrease" | "Vertical Small Increase" | "Vertical Large Increase")
}

fn describe(e: &Element) -> Option<String> {
    if e.password {
        return Some("pwd (password field)".into());
    }
    let name = redact(&sanitize(&e.name, 60));
    if name.is_empty() || !worth_keeping(&e.role, &name) {
        return None;
    }
    // Not whether it is greyed out: that is true only for this moment.
    Some(format!("{} \"{name}\"", e.role))
}

/// Saved knowledge must not carry personal data: email addresses and long
/// digit runs (phone, card, account numbers) are replaced.
pub fn redact(s: &str) -> String {
    // A label that carries an email is an account label: drop the name with it.
    if s.split(' ').any(|w| w.contains('@') && w.contains('.')) {
        return "[account]".into();
    }
    s.split(' ')
        .map(|w| {
            let digits = w.chars().filter(char::is_ascii_digit).count();
            if w.contains('@') && w.contains('.') {
                "[email]".to_string()
            } else if digits >= 7 {
                "[number]".to_string()
            } else {
                w.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn collect(into: &mut Vec<String>, els: &[Element], seen: &mut std::collections::HashSet<String>) {
    for e in els {
        if let Some(d) = describe(e) {
            if seen.insert(d.clone()) {
                into.push(d);
            }
        }
    }
}

/// Words that mark a control we will never press while exploring.
const NEVER_PRESS: &[&str] = &[
    "delete", "remove", "reset", "sign out", "log out", "logout", "uninstall", "format", "erase", "clear", "close", "exit", "quit",
    "send", "buy", "pay", "publish", "post", "submit", "restart", "shut", "discard", "empty", "factory", "wipe",
];

fn pressable(e: &Element) -> bool {
    let n = e.name.to_lowercase();
    e.enabled && !e.name.is_empty() && !NEVER_PRESS.iter().any(|w| n.contains(w))
}

/// Explore the app, add it to what is already known, save it, and say what
/// was learned.
pub fn learn(target: &WindowInfo, deep: bool, progress: &dyn Fn(&str)) -> Result<(AppMap, String)> {
    let mut map = explore(target, deep, progress)?;
    let old = AppMap::load(&map.exe);
    let known: std::collections::HashSet<String> = old.iter().flat_map(|m| m.sections.values().flatten().cloned()).collect();
    let new = map.sections.values().flatten().filter(|i| !known.contains(*i)).count();
    if let Some(o) = old {
        map.merge(o);
    }
    if map.count() == 0 {
        bail!("{} shows no controls Windfall can read right now; open its main window and try again", app_name(&target.title, &target.exe));
    }
    map.save()?;
    let report = map.report(new);
    Ok((map, report))
}

/// The labels an app draws itself (Blender, games, some editors), read from a
/// picture of its own window, never of whatever lies over it.
fn read_labels(target: &WindowInfo) -> Vec<Element> {
    use windfall_win::capture;
    let own = capture::capture_window(target.hwnd, target.rect).ok().filter(|f| !f.is_black());
    let frame = own.or_else(|| {
        winlist::activate(target.handle());
        std::thread::sleep(Duration::from_millis(400));
        let front = winlist::foreground().is_some_and(|f| f.hwnd == target.hwnd);
        capture::capture(target.rect).ok().filter(|f| front && !f.is_black())
    });
    let mut els = frame.and_then(|f| windfall_win::ocr::as_elements(&f, 1, 120).ok()).unwrap_or_default();
    // Numbers and scraps are values, not controls.
    els.retain(|e| e.name.chars().filter(|c| c.is_alphabetic()).count() >= 3 && e.name.chars().filter(|c| c.is_ascii_digit()).count() < 3);
    els
}

/// Explore the app in `target`.
///
/// Shallow (default): one deep UI Automation read, nothing is pressed.
/// Deep: also selects each tab and opens each menu-bar menu (then closes it
/// with Esc), reading what appears. Tabs and menu titles are navigation;
/// buttons, checkboxes and menu *commands* are never pressed.
pub fn explore(target: &WindowInfo, deep: bool, progress: &dyn Fn(&str)) -> Result<AppMap> {
    if target.is_own() {
        bail!("that is Windfall's own window");
    }
    if winlist::is_elevated(target.pid) && !winlist::self_elevated() {
        bail!("{} runs as administrator; Windows blocks reading it from a normal app", target.exe);
    }
    let mut map = AppMap {
        exe: target.exe.clone(),
        // The app's name, not the document that happens to be open.
        title: app_name(&target.title, &target.exe),
        explored: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        sections: BTreeMap::new(),
    };
    let mut seen = std::collections::HashSet::new();
    progress(&format!("reading {}", target.exe));
    // Store apps: their content only joins the frame once it is shown.
    let mut read_hwnd = target.hwnd;
    if target.class == "ApplicationFrameWindow" {
        winlist::activate(target.handle());
        std::thread::sleep(Duration::from_millis(900));
        if let Some(core) = winlist::hosted_core(target.handle(), &target.title) {
            // Still detached (activation refused): read the app window itself.
            if uia::snapshot(target.hwnd, 50).map(|e| e.len()).unwrap_or(0) < 8 {
                read_hwnd = core.0 as isize;
            }
        }
    }
    // Freshly opened apps build their UI for a moment; stop quickly on sparse
    // OpenGL/canvas apps (e.g. Blender) instead of burning ~50 s in UIA retries.
    let mut base = uia::snapshot(read_hwnd, 800).context("UI Automation read failed")?;
    let mut stable = 0u8;
    for _ in 0..4 {
        if crate::observe::meaningful_control_count(&base) >= 8 && stable >= 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(if base.len() < 8 { 300 } else { 250 }));
        let again = uia::snapshot(read_hwnd, 800).unwrap_or_default();
        if again.len() > base.len() {
            base = again;
            stable = 0;
        } else {
            stable += 1;
            if stable >= 2 {
                break;
            }
        }
    }
    if is_browser(&target.exe) {
        // The page is the user's, and different every time: keep the browser.
        let page = base.iter().filter(|e| e.role == "doc").map(|e| e.rect).max_by_key(|r| r.w as i64 * r.h as i64);
        if let Some(p) = page {
            base.retain(|e| !p.contains(e.rect.center().0, e.rect.center().1));
        }
        base.retain(|e| e.role != "tab" && browser_button(&e.name));
    }
    let mut main = Vec::new();
    collect(&mut main, &base, &mut seen);
    if !main.is_empty() {
        map.sections.insert("main".into(), main);
    }
    let mut keys: Vec<(String, String)> = uia::shortcuts(read_hwnd).unwrap_or_default();
    // OpenGL/custom-rendered apps expose only window chrome via UIA; capture
    // their visible menus, workspaces, and panels via offline Windows OCR.
    if crate::observe::meaningful_control_count(&base) < 5 && !target.rect.is_empty() {
        progress("reading labels from the screen");
        let mut ocr_items = Vec::new();
        collect(&mut ocr_items, &read_labels(target), &mut seen);
        if !ocr_items.is_empty() {
            map.sections.insert("ocr".into(), ocr_items);
        }
        return Ok(map);
    }
    let save_keys = |map: &mut AppMap, keys: &[(String, String)]| {
        let mut v: Vec<String> = keys.iter().map(|(n, k)| format!("{} = {k}", redact(&sanitize(n, 40)))).collect();
        v.sort();
        v.dedup();
        if !v.is_empty() {
            map.sections.insert("shortcuts".into(), v);
        }
    };
    if !deep {
        save_keys(&mut map, &keys);
        return Ok(map);
    }

    let originally_selected = base.iter().find(|e| e.role == "tab" && e.focused).map(|e| e.name.clone());
    let top = target.rect.y + 140; // menu bars live near the top of the window
    let tabs: Vec<String> = base.iter().filter(|e| e.role == "tab" && !tabs_are_documents(&target.exe) && pressable(e)).map(|e| e.name.clone()).take(24).collect();
    let menus: Vec<String> =
        base.iter().filter(|e| e.role == "mi" && e.rect.y < top && pressable(e) && e.name != "System").map(|e| e.name.clone()).take(12).collect();

    let press_named = |role: &str, name: &str| -> Result<()> {
        let els = uia::snapshot(target.hwnd, 800)?;
        let e = els.iter().find(|e| e.role == role && e.name == name).context("control moved or vanished")?;
        uia::act(e.id, uia::Action::Press, "")?;
        Ok(())
    };

    for t in &tabs {
        if windfall_win::hooks::stop_requested() {
            break;
        }
        progress(&format!("tab {t}"));
        if press_named("tab", t).is_err() {
            continue;
        }
        std::thread::sleep(Duration::from_millis(450));
        if let Ok(els) = uia::snapshot(target.hwnd, 800) {
            let mut items = Vec::new();
            collect(&mut items, &els, &mut seen);
            if !items.is_empty() {
                map.sections.insert(format!("tab: {}", sanitize(t, 40)), items);
            }
        }
    }
    if let Some(t) = originally_selected {
        let _ = press_named("tab", &t);
    }

    for m in &menus {
        if windfall_win::hooks::stop_requested() {
            break;
        }
        progress(&format!("menu {m}"));
        if press_named("mi", m).is_err() {
            continue;
        }
        std::thread::sleep(Duration::from_millis(350));
        // Popup menus are separate top-level windows of the same process.
        let mut items = Vec::new();
        for w in winlist::top_windows().iter().filter(|w| w.pid == target.pid && w.hwnd != target.hwnd) {
            if let Ok(els) = uia::snapshot(w.hwnd, 200) {
                collect(&mut items, &els, &mut seen);
            }
            keys.extend(uia::shortcuts(w.hwnd).unwrap_or_default());
        }
        if let Ok(els) = uia::snapshot(target.hwnd, 800) {
            collect(&mut items, &els, &mut seen);
        }
        keys.extend(uia::shortcuts(target.hwnd).unwrap_or_default());
        let esc = windfall_core::command::parse_combo("esc").unwrap_or_default();
        let _ = windfall_win::background::press(target.handle(), &esc);
        let _ = windfall_win::background::press(target.handle(), &esc);
        std::thread::sleep(Duration::from_millis(150));
        if !items.is_empty() {
            map.sections.insert(format!("menu: {}", sanitize(m, 40)), items);
        }
    }
    save_keys(&mut map, &keys);
    Ok(map)
}

/// Open `app` (or reuse its already-running window) and return its handle.
pub fn open_and_find(app: &str, timeout: Duration) -> Result<WindowInfo> {
    if let Some(existing) = winlist::find_window(app) {
        if !existing.is_own() {
            winlist::activate(existing.handle());
            std::thread::sleep(Duration::from_millis(120));
            return Ok(winlist::info_of(existing.hwnd).unwrap_or(existing));
        }
    }
    let o = windfall_win::launch::open(app)?;
    let start = std::time::Instant::now();
    let w = o.window.or_else(|| winlist::find_window(app)).ok_or_else(|| anyhow::anyhow!("{app} opened but no window appeared"))?;
    // Let the app draw its controls, then take its title and size again.
    while start.elapsed() < timeout.min(Duration::from_millis(900)) {
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok(winlist::info_of(w.hwnd).unwrap_or(w))
}

// ---------------------------------------------------------------- recipes

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Recipe {
    pub task: String,
    pub app: String,
    pub steps: Vec<String>,
    pub when: String,
    /// Successful runs (model or replay) and failed replays.
    #[serde(default = "one")]
    pub wins: u32,
    #[serde(default)]
    pub losses: u32,
    /// Fastest successful run, seconds (0 = unknown).
    #[serde(default)]
    pub secs: f32,
}

fn one() -> u32 {
    1
}

fn unique_tmp(path: &std::path::Path) -> PathBuf {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("dat");
    path.with_extension(format!("{ext}.{}.{n}.tmp", std::process::id()))
}

fn write_recipes(all: &[Recipe]) -> Result<()> {
    std::fs::create_dir_all(data_dir())?;
    let body: String = all.iter().filter_map(|r| serde_json::to_string(r).ok()).map(|s| s + "\n").collect();
    let tmp = unique_tmp(&recipes_path());
    std::fs::write(&tmp, body)?;
    std::fs::rename(tmp, recipes_path())?;
    Ok(())
}

/// A replay of this recipe failed; after two it is only used as a hint.
pub fn recipe_failed(task: &str, app: &str) {
    let mut all = recipes();
    if let Some(r) = all
        .iter_mut()
        .filter(|r| (app.is_empty() || r.app.is_empty() || r.app.eq_ignore_ascii_case(app)) && similarity(task, &r.task) >= 0.9)
        .max_by_key(|r| r.wins)
    {
        r.losses += 1;
        let _ = write_recipes(&all);
    }
}

/// Ordered content words preserving single-character identifiers/digits
/// (so "Lab 1" != "Lab 2", "file A" != "file B", and "turn on" != "turn off").
pub fn content_words(s: &str) -> Vec<String> {
    const STOP: &[&str] = &["the", "a", "an", "to", "and", "in", "of", "my", "for", "it", "please", "with", "me", "this", "that", "then"];
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty() && !STOP.contains(w))
        .map(str::to_string)
        .collect()
}

fn words(s: &str) -> std::collections::HashSet<String> {
    content_words(s).into_iter().collect()
}

/// Similarity of two task texts: Jaccard over content words.
pub fn similarity(a: &str, b: &str) -> f32 {
    let (a, b) = (words(a), words(b));
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    a.intersection(&b).count() as f32 / a.union(&b).count() as f32
}

/// Replace `#N` in an action line's target slot (outside quoted strings!) with
/// the element's role and name so literals like `type #3 "Issue #4"` stay intact.
pub fn named_step(line: &str, els: &[Element]) -> String {
    let mut out = String::with_capacity(line.len() + 24);
    let mut chars = line.chars().peekable();
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    while let Some(c) = chars.next() {
        if let Some(q) = in_quote {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == q {
                in_quote = None;
            }
            continue;
        }
        if c == '"' || c == '\'' {
            in_quote = Some(c);
            out.push(c);
            continue;
        }
        if c == '#' && chars.peek().is_some_and(|d| d.is_ascii_digit()) {
            let mut n = String::new();
            while let Some(d) = chars.peek().filter(|d| d.is_ascii_digit()) {
                n.push(*d);
                chars.next();
            }
            match n.parse::<u32>().ok().and_then(|id| els.iter().find(|e| e.id == id)) {
                Some(e) if e.password || windfall_core::safety::is_sensitive_field(&e.name) => out.push_str("[password field]"),
                Some(e) => out.push_str(&format!("[{} \"{}\"]", e.role, redact(&sanitize(&e.name, 40)))),
                None => {
                    out.push('#');
                    out.push_str(&n);
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Record a successful run. The same task (near-identical wording, same app)
/// keeps one recipe: the shortest successful path, its win count and best time.
pub fn save_recipe(task: &str, app: &str, steps: &[String]) -> Result<()> {
    save_recipe_timed(task, app, steps, 0.0)
}

pub fn save_recipe_timed(task: &str, app: &str, steps: &[String], secs: f32) -> Result<()> {
    if steps.is_empty() || steps.len() > 60 {
        return Ok(());
    }
    // Never keep what was typed into a password or sensitive field, or unanchored `type` payloads.
    if steps.iter().any(|s| s.contains("[password field]")) {
        return Ok(());
    }
    if steps.iter().any(|s| {
        let low = s.trim_start().to_ascii_lowercase();
        low.starts_with("type \"") || low.starts_with("type '")
    }) {
        return Ok(());
    }
    if confused(steps) {
        return Ok(());
    }
    let when = chrono::Local::now().format("%Y-%m-%d").to_string();
    let mut all = recipes();
    // A task that opens its own app works whatever is in front, so its wins
    // count together instead of once per app that happened to be there.
    let anywhere = opens_first(steps);
    let app = if anywhere { "" } else { app };
    if let Some(r) = all.iter_mut().find(|r| (r.app == app || (anywhere && opens_first(&r.steps))) && similarity(task, &r.task) >= 0.9) {
        r.app = app.to_string();
        r.wins += 1;
        r.when = when;
        // A shorter path that worked replaces a longer one, and a path that
        // works again clears an earlier failed replay.
        if steps.len() < r.steps.len() || r.losses > 0 {
            r.steps = steps.to_vec();
            r.losses = 0;
        }
        if secs > 0.0 && (r.secs == 0.0 || secs < r.secs) {
            r.secs = secs;
        }
    } else {
        all.push(Recipe { task: sanitize(task, 200), app: app.to_string(), steps: steps.to_vec(), when, wins: 1, losses: 0, secs });
    }
    // Keep the file small: newest 500.
    let excess = all.len().saturating_sub(500);
    all.drain(..excess);
    write_recipes(&all)
}

/// Does the task start by opening what it needs?
fn opens_first(steps: &[String]) -> bool {
    steps.first().is_some_and(|s| {
        let l = s.trim_start().to_ascii_lowercase();
        l.starts_with("open ") || l.starts_with("reveal ")
    })
}

/// The same folder, check box or menu pressed twice in a row: it was opened
/// and shut again, so these steps are not a way to do the task.
fn confused(steps: &[String]) -> bool {
    let flips = |s: &str| ["[node ", "[chk ", "[mi ", "[combo "].iter().any(|r| s.contains(r));
    steps.windows(2).any(|w| w[0] == w[1] && flips(&w[0]))
}

/// Confused ones saved by earlier versions are left out, and go with the next save.
pub fn recipes() -> Vec<Recipe> {
    std::fs::read_to_string(recipes_path())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .filter(|r: &Recipe| !confused(&r.steps))
        .collect()
}

/// The best earlier recipe for this task in the same app (or starting with `open`).
pub fn recall(task: &str, current_app: &str) -> Option<Recipe> {
    let mut best: Option<(f32, Recipe)> = None;
    for r in recipes() {
        let starts_with_open = r.steps.first().is_some_and(|s| {
            let l = s.trim_start().to_ascii_lowercase();
            l.starts_with("open ") || l.starts_with("reveal ")
        });
        if !starts_with_open && !current_app.is_empty() && !r.app.is_empty() && !r.app.eq_ignore_ascii_case(current_app) {
            continue;
        }
        let s = similarity(task, &r.task);
        if s >= 0.5 && best.as_ref().is_none_or(|(b, _)| s >= *b) {
            best = Some((s, r));
        }
    }
    best.map(|(_, r)| r)
}

pub fn recipe_hint(r: &Recipe) -> String {
    let steps: Vec<&str> = r.steps.iter().map(String::as_str).take(20).collect();
    sanitize(
        &format!(
            "An earlier successful run of \"{}\"{} did: {}. Reuse it if the screen matches; element numbers differ now, so match by name.",
            r.task,
            if r.app.is_empty() { String::new() } else { format!(" in {}", r.app) },
            steps.join(" ; ")
        ),
        900,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use windfall_core::Rect;

    #[test]
    fn flipping_a_folder_is_not_a_way_to_do_it() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(confused(&s(&["press [node \"src\"]", "press [node \"src\"]"])));
        assert!(!confused(&s(&["press [node \"web\"]", "press [node \"src\"]"])));
        assert!(!confused(&s(&["press down", "press down", "click [btn \"+\"]", "click [btn \"+\"]"])));
    }

    fn el(id: u32, role: &str, name: &str) -> Element {
        Element {
            id,
            role: role.into(),
            name: name.into(),
            rect: Rect::new(0, 0, 10, 10),
            enabled: true,
            focused: false,
            password: role == "pwd",
            value: None,
            runtime_id: vec![],
            patterns: vec![],
        }
    }

    #[test]
    fn similarity_matches_rephrasing() {
        assert!(similarity("turn on dark mode in settings", "Turn on Dark Mode in Settings please") > 0.9);
        assert!(similarity("turn on dark mode", "open downloads folder") < 0.2);
        // Preserves digits, 1-char IDs, and on/off polarity.
        assert!(similarity("open Lab 1", "open Lab 2") < 0.9);
        assert!(similarity("turn on bluetooth", "turn off bluetooth") < 0.9);
    }

    #[test]
    fn named_steps_and_passwords() {
        let els = vec![el(3, "btn", "Save"), el(4, "pwd", "Password")];
        assert_eq!(named_step("press #3", &els), "press [btn \"Save\"]");
        assert_eq!(named_step("type #4 \"x\"", &els), "type [password field] \"x\"");
        assert_eq!(named_step("type #3 \"Issue #4\"", &els), "type [btn \"Save\"] \"Issue #4\"");
        assert_eq!(named_step("press #99", &els), "press #99");
    }

    #[test]
    fn summary_respects_budget() {
        let mut m = AppMap { exe: "notepad.exe".into(), ..Default::default() };
        m.sections.insert("main".into(), (0..200).map(|i| format!("btn \"Button {i}\"")).collect());
        let s = m.summary("", 300);
        assert!(s.chars().count() <= 301, "{}", s.len());
        assert!(s.contains("Button 0"));
    }

    #[test]
    fn summary_starts_with_what_the_task_needs() {
        let mut m = AppMap { exe: "mspaint.exe".into(), title: "Paint".into(), ..Default::default() };
        m.sections.insert("main".into(), (0..100).map(|i| format!("btn \"Colour {i}\"")).collect());
        m.sections.insert("menu: File".into(), vec!["mi \"Export picture\"".into()]);
        m.sections.insert("shortcuts".into(), vec!["Save = ctrl+s".into()]);
        let s = m.summary("export this as a png", 220);
        assert!(s.contains("[for this task] mi \"Export picture\" in menu: File"), "{s}");
        assert!(s.find("ctrl+s").unwrap() < s.find("Colour 0").unwrap_or(usize::MAX), "{s}");
    }

    #[test]
    fn a_quick_look_keeps_the_menus_found_before() {
        let map = |k: &str, v: &str| {
            let mut m = AppMap { exe: "x.exe".into(), title: "X app".into(), ..Default::default() };
            m.sections.insert(k.into(), vec![v.into()]);
            m
        };
        let mut now = map("main", "btn \"New\"");
        let mut old = map("main", "btn \"Old\"");
        old.merge(map("menu: File", "mi \"Open\""));
        now.merge(old);
        assert_eq!(now.sections["main"], ["btn \"New\""]);
        assert!(now.sections.contains_key("menu: File"));
        let (mut quick, thorough) = (map("shortcuts", "Save = ctrl+s"), map("shortcuts", "Redo = ctrl+y"));
        quick.merge(thorough);
        assert_eq!(quick.sections["shortcuts"], ["Redo = ctrl+y", "Save = ctrl+s"]);
        assert_eq!(now.report(1), "Learned X app: 2 controls, 1 menu (1 new). Tasks there start knowing where these are.");
    }

    #[test]
    fn keeps_controls_not_files_or_labels() {
        assert!(worth_keeping("btn", "Save") && worth_keeping("item", "Dark red") && worth_keeping("item", "Version 2.0"));
        for (role, name) in [("text", "9 items"), ("item", "windfall.exe"), ("group", "Today"), ("btn", "Close"), ("item", "plan v2.docx")] {
            assert!(!worth_keeping(role, name), "{role} {name}");
        }
        assert!(browser_button("Downloads") && browser_button("Settings and more (Alt+F)"));
        assert!(!browser_button("Jo (Work)") && !browser_button("GSoC group - Closed") && !browser_button("Back pain clinic"));
        assert_eq!(app_name("Untitled - Paint", "mspaint.exe"), "Paint");
        assert_eq!(app_name("tree [C:\\x\\y.blend] - Blender 5.3.1", "blender.exe"), "Blender");
        assert_eq!(app_name("", "spotify.exe"), "Spotify");
    }

    #[test]
    fn redacts_personal_data() {
        assert_eq!(redact("Jo Doe jo@example.com"), "[account]");
        assert_eq!(redact("Call +91 9876543210"), "Call +91 [number]");
        assert_eq!(redact("Windows 11 version 24H2"), "Windows 11 version 24H2");
    }

    #[test]
    fn never_press_destructive() {
        assert!(!pressable(&el(1, "tab", "Delete account")));
        assert!(pressable(&el(1, "tab", "General")));
    }
}
