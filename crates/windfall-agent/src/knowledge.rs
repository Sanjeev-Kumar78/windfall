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
        serde_json::from_slice(&std::fs::read(Self::path(exe)).ok()?).ok()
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

    /// A compact summary for the prompt, at most `budget` characters.
    /// Interactive controls first; text labels are left out.
    pub fn summary(&self, budget: usize) -> String {
        let mut s = format!("Known layout of {} (explored earlier): ", self.exe);
        for (section, items) in &self.sections {
            let useful: Vec<&String> = items.iter().filter(|i| !i.starts_with("text ") && !i.starts_with("img ")).collect();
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

fn describe(e: &Element) -> Option<String> {
    if e.password {
        return Some("pwd (password field)".into());
    }
    let name = redact(&sanitize(&e.name, 60));
    if name.is_empty() {
        return None;
    }
    Some(format!("{} \"{name}\"{}", e.role, if e.enabled { "" } else { " off" }))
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
        title: sanitize(&target.title, 80),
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
    let mut main = Vec::new();
    collect(&mut main, &base, &mut seen);
    map.sections.insert("main".into(), main);
    // OpenGL/custom-rendered apps expose only window chrome via UIA; capture
    // their visible menus, workspaces, and panels via offline Windows OCR.
    if crate::observe::meaningful_control_count(&base) < 5 && !target.rect.is_empty() {
        progress("ocr fallback");
        if let Ok(frame) = windfall_win::capture::capture(target.rect) {
            if !frame.is_black() {
                if let Ok(ocr_els) = windfall_win::ocr::as_elements(&frame, 1, 80) {
                    let mut ocr_items = Vec::new();
                    collect(&mut ocr_items, &ocr_els, &mut seen);
                    if !ocr_items.is_empty() {
                        map.sections.insert("ocr".into(), ocr_items);
                    }
                }
            }
        }
        return Ok(map);
    }
    if !deep {
        return Ok(map);
    }

    let originally_selected = base.iter().find(|e| e.role == "tab" && e.focused).map(|e| e.name.clone());
    let top = target.rect.y + 140; // menu bars live near the top of the window
    let tabs: Vec<String> = base.iter().filter(|e| e.role == "tab" && pressable(e)).map(|e| e.name.clone()).take(24).collect();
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
        }
        if let Ok(els) = uia::snapshot(target.hwnd, 800) {
            collect(&mut items, &els, &mut seen);
        }
        let esc = windfall_core::command::parse_combo("esc").unwrap_or_default();
        let _ = windfall_win::background::press(target.handle(), &esc);
        let _ = windfall_win::background::press(target.handle(), &esc);
        std::thread::sleep(Duration::from_millis(150));
        if !items.is_empty() {
            map.sections.insert(format!("menu: {}", sanitize(m, 40)), items);
        }
    }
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
    let before: std::collections::HashSet<isize> = winlist::top_windows().iter().map(|w| w.hwnd).collect();
    windfall_win::launch::open(app)?;
    let start = std::time::Instant::now();
    let needle = app.to_lowercase();
    while start.elapsed() < timeout {
        std::thread::sleep(Duration::from_millis(300));
        let wins = winlist::top_windows();
        if wins.iter().any(|w| !before.contains(&w.hwnd) && !w.is_own() && !w.title.is_empty()) {
            // Several windows may appear (a Store app's own window plus an
            // ApplicationFrameHost shell). Let them settle, then prefer the
            // app's own window, then the largest.
            std::thread::sleep(Duration::from_millis(900));
            let mut fresh: Vec<WindowInfo> = winlist::top_windows()
                .into_iter()
                .filter(|w| !before.contains(&w.hwnd) && !w.is_own() && !w.title.is_empty())
                .collect();
            fresh.sort_by_key(|w| (w.exe.eq_ignore_ascii_case("applicationframehost.exe"), -(w.rect.w as i64 * w.rect.h as i64)));
            if let Some(w) = fresh.into_iter().next() {
                return Ok(w);
            }
        }
        // Single-instance apps reuse their window.
        if start.elapsed() > Duration::from_millis(2500) {
            if let Some(w) = wins.iter().find(|w| !w.is_own() && (w.exe.to_lowercase().contains(&needle) || w.title.to_lowercase().contains(&needle))) {
                return Ok(w.clone());
            }
        }
    }
    bail!("{app} opened but no window appeared")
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
    let when = chrono::Local::now().format("%Y-%m-%d").to_string();
    let mut all = recipes();
    if let Some(r) = all.iter_mut().find(|r| r.app == app && similarity(task, &r.task) >= 0.9) {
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

pub fn recipes() -> Vec<Recipe> {
    std::fs::read_to_string(recipes_path())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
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
            "An earlier successful run of \"{}\" in {} did: {}. Reuse it if the screen matches; element numbers differ now, so match by name.",
            r.task,
            r.app,
            steps.join(" ; ")
        ),
        900,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use windfall_core::Rect;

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
        let s = m.summary(300);
        assert!(s.chars().count() <= 301, "{}", s.len());
        assert!(s.contains("Button 0"));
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
