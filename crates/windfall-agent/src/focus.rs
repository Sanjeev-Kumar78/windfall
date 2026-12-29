//! The window a task works in.
//!
//! In Background mode the user goes on working in other windows, so "the
//! window in front" says nothing about the task. A task therefore holds one
//! exact window (a handle, not an app name): bringing another app forward, or
//! opening a second copy of the same app, does not move it. It changes only
//! when the task opens or switches to a window, or when its own action opens
//! one. If the window closes, the task has none until it picks one; it never
//! falls back to whatever the user has in front.

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use windfall_win::{winlist, WindowInfo};

/// A window that appears this long after an action is taken as its result.
const NEW_WINDOW_MS: u32 = 15_000;
/// Another app coming to the front counts only right after an action.
const OTHER_APP_MS: u32 = 3_000;

struct Held {
    /// The windows this task uses, the current one last. Empty: none yet.
    used: Vec<(isize, String)>,
    /// Every window seen so far, to notice new ones.
    known: Vec<isize>,
    /// The window in front when the last action began, and when that was.
    acted: Option<(isize, u32)>,
    /// When the task (or this batch) began: input after it is the user working.
    began: u32,
    /// The current window closed: its title.
    lost: Option<String>,
    /// For the model's next look.
    news: Vec<String>,
    /// Without a task around it (MCP batches), forget after this time.
    until: Option<Instant>,
}

static HELD: Mutex<Option<Held>> = Mutex::new(None);

fn lock() -> MutexGuard<'static, Option<Held>> {
    let mut g = HELD.lock().unwrap_or_else(|e| e.into_inner());
    if g.as_ref().is_some_and(|h| h.until.is_some_and(|t| Instant::now() > t)) {
        *g = None;
        winlist::set_preferred(Vec::new());
    }
    g
}

fn is_app(w: &WindowInfo) -> bool {
    !w.is_windfall() && w.class != "Progman" && w.class != "WorkerW" && w.class != "Shell_TrayWnd"
}

fn short(t: &str) -> String {
    windfall_core::elements::sanitize(t, 60)
}

impl Held {
    fn new(w: Option<&WindowInfo>, until: Option<Instant>) -> Held {
        let mut h = Held {
            used: Vec::new(),
            known: winlist::app_windows().iter().map(|w| w.hwnd).collect(),
            acted: None,
            began: winlist::tick(),
            lost: None,
            news: Vec::new(),
            until,
        };
        if let Some(w) = w.filter(|w| is_app(w)) {
            h.take(w);
        }
        h
    }

    fn take(&mut self, w: &WindowInfo) {
        self.used.retain(|(h, _)| *h != w.hwnd);
        self.used.push((w.hwnd, w.title.clone()));
        self.lost = None;
        if !self.known.contains(&w.hwnd) {
            self.known.push(w.hwnd);
        }
        winlist::set_preferred(self.used.iter().rev().map(|(h, _)| *h).collect());
    }

    /// Drop closed windows; go back to the one the task used before, if any.
    fn prune(&mut self) {
        let Some((h, title)) = self.used.last().cloned() else { return };
        if winlist::usable(h) {
            return;
        }
        self.used.retain(|(h, _)| winlist::usable(*h));
        match self.used.last() {
            Some((h, _)) => {
                let now = winlist::info_of(*h).map(|w| format!("W{} \"{}\"", winlist::number(&w), short(&w.title))).unwrap_or_default();
                self.news.push(format!("\"{}\" closed; you are back in {now}", short(&title)));
            }
            None => self.lost = Some(title),
        }
        winlist::set_preferred(self.used.iter().rev().map(|(h, _)| *h).collect());
    }
}

/// Holds the window while a task or batch runs; dropped at its end.
pub struct Hold(bool);

impl Drop for Hold {
    fn drop(&mut self) {
        if self.0 {
            *lock() = None;
            winlist::set_preferred(Vec::new());
        }
    }
}

/// Start a task in window `w` (None: it takes the first one it acts in).
pub fn begin(w: Option<&WindowInfo>) -> Hold {
    *lock() = Some(Held::new(w, None));
    Hold(true)
}

/// Hold the window for one batch of lines. A client that sends many small
/// batches (`keep`) goes on holding it between them, for that long.
pub fn batch(w: Option<&WindowInfo>, keep: Option<Duration>) -> Hold {
    let mut g = lock();
    match (g.as_mut(), keep) {
        (Some(h), _) => {
            h.began = winlist::tick();
            // The client looked at another window since, and means that one.
            if let Some(w) = w.filter(|w| is_app(w) && h.used.last().is_some_and(|(u, _)| *u != w.hwnd)) {
                h.take(w);
            }
            if h.until.is_some() {
                h.until = keep.map(|k| Instant::now() + k);
            }
            Hold(false)
        }
        (None, k) => {
            *g = Some(Held::new(w, k.map(|k| Instant::now() + k)));
            Hold(k.is_none())
        }
    }
}

/// The task opened or switched to this window.
pub fn use_window(w: &WindowInfo) {
    if let Some(h) = lock().as_mut() {
        h.take(w);
    }
}

pub enum Now {
    /// No task holds a window: the one in front counts.
    Free,
    /// The task is in this window (or the dialog that blocks it).
    In(WindowInfo),
    /// Its window closed.
    Lost,
}

/// Where the task is now. `front` is what counts when it has no window yet.
pub fn now(front: impl FnOnce() -> Option<WindowInfo>) -> Now {
    let mut g = lock();
    let Some(h) = g.as_mut() else { return Now::Free };
    h.prune();
    if h.lost.is_some() {
        return Now::Lost;
    }
    if h.used.is_empty() {
        match front().filter(is_app) {
            Some(w) => h.take(&w),
            None => return Now::Free,
        }
    }
    let id = h.used.last().map(|(h, _)| *h).unwrap_or(0);
    let mut at = winlist::info_of(id);
    for _ in 0..4 {
        match at.as_ref().and_then(|w| winlist::blocking_dialog(w.hwnd)) {
            Some(d) => at = Some(d),
            None => break,
        }
    }
    match at {
        Some(w) => {
            if let Some(l) = h.used.last_mut().filter(|l| l.0 == w.hwnd) {
                l.1 = w.title.clone();
            }
            Now::In(w)
        }
        None => Now::Lost,
    }
}

/// An action is about to run.
pub fn acting() {
    if let Some(h) = lock().as_mut() {
        // A slow window from the action before this one.
        h.follow();
        h.known = winlist::app_windows().iter().map(|w| w.hwnd).chain(h.used.iter().map(|u| u.0)).collect();
        h.acted = Some((winlist::foreground().map_or(0, |w| w.hwnd), winlist::tick()));
    }
}

/// Did the action open or raise a window? Then the task goes on there. When
/// the user was typing or clicking meanwhile it may be theirs, so a separate
/// window is only reported.
pub fn follow() {
    if let Some(h) = lock().as_mut() {
        h.follow();
    }
}

impl Held {
    fn follow(&mut self) {
        let h = self;
        h.prune();
        let Some((front_then, at)) = h.acted else { return };
        let Some(cur) = h.used.last().and_then(|(c, _)| winlist::info_of(*c)) else { return };
        let since = winlist::tick().wrapping_sub(at);
        if since > NEW_WINDOW_MS {
            h.acted = None;
            return;
        }
        let user_active = after(winlist::last_input(), at);
        let front = winlist::foreground();
        let all = winlist::app_windows();
        let fresh: Vec<WindowInfo> = all.iter().filter(|w| !h.known.contains(&w.hwnd)).cloned().collect();
        h.known.extend(fresh.iter().map(|w| w.hwnd));
        for w in &fresh {
            let in_front = front.as_ref().is_some_and(|f| f.hwnd == w.hwnd);
            let what = Seen { ours: winlist::belongs(w.hwnd, cur.hwnd), same_app: w.pid == cur.pid || w.exe == cur.exe, in_front, user_active, since };
            match judge(&what) {
                Verdict::Follow => {
                    h.take(w);
                    return;
                }
                Verdict::Tell => h.news.push(format!(
                    "a new window opened, W{} {} \"{}\": switch \"W{}\" only if your action opened it (the user is working too)",
                    winlist::number(w), w.exe.trim_end_matches(".exe"), short(&w.title), winlist::number(w)
                )),
                Verdict::Ignore => {}
            }
        }
        // A link that opened in a browser window that was already there.
        if let Some(f) = front.filter(|f| !user_active && since < OTHER_APP_MS && f.hwnd != front_then && f.hwnd != cur.hwnd) {
            if is_app(&f) && !f.title.is_empty() && !winlist::is_floating(&f) && !winlist::belongs(cur.hwnd, f.hwnd) && all.iter().any(|w| w.hwnd == f.hwnd) {
                h.take(&f);
            }
        }
    }
}

/// `a` is later than `b` on the wrapping millisecond clock.
fn after(a: u32, b: u32) -> bool {
    a != b && a.wrapping_sub(b) < u32::MAX / 2
}

struct Seen {
    ours: bool,
    same_app: bool,
    in_front: bool,
    user_active: bool,
    since: u32,
}

#[derive(Debug, PartialEq)]
enum Verdict {
    Follow,
    Tell,
    Ignore,
}

fn judge(s: &Seen) -> Verdict {
    if s.ours {
        Verdict::Follow
    } else if s.user_active {
        if s.same_app { Verdict::Tell } else { Verdict::Ignore }
    } else if s.same_app || (s.in_front && s.since < OTHER_APP_MS) {
        Verdict::Follow
    } else {
        Verdict::Ignore
    }
}

/// What the model should know about its window, once.
pub fn news(target: Option<&WindowInfo>) -> Option<String> {
    let mut g = lock();
    let h = g.as_mut()?;
    let mut out = std::mem::take(&mut h.news);
    if let Some(t) = &h.lost {
        out.push(format!(
            "the window this task was using, \"{}\", is closed. If that was the task, finish. If not, open or switch to the window it needs, or finish with done and say it closed. Do not act in the user's other windows",
            short(t)
        ));
    } else if target.is_some_and(winlist::is_minimized) {
        out.push("your window is minimized, so the picture does not show it; `window restore` to go on".into());
    }
    (!out.is_empty()).then(|| out.join("; "))
}

/// The window the user is working in while a task runs elsewhere: they have
/// used the mouse or keyboard since it began, and it is not the task's.
pub fn user_window() -> Option<WindowInfo> {
    let g = lock();
    let h = g.as_ref()?;
    // The click or key that started the task is not work.
    if !after(winlist::last_input(), h.began.wrapping_add(700)) {
        return None;
    }
    let f = winlist::foreground()?;
    let mine = h.used.last().is_some_and(|(c, _)| winlist::belongs(f.hwnd, *c));
    (is_app(&f) && !f.title.is_empty() && !mine).then_some(f)
}

/// The app in front when it is not `target`: a press or typing in the
/// background must leave it there, also while the user is only reading.
pub fn other_front(target: isize) -> Option<WindowInfo> {
    winlist::foreground().filter(|f| is_app(f) && !f.title.is_empty() && !winlist::belongs(f.hwnd, target))
}

/// Give the keyboard back if an action pulled `target` in front of the user.
pub fn give_back(user: Option<WindowInfo>, target: Option<isize>) {
    let (Some(u), Some(t)) = (user, target) else { return };
    if !winlist::usable(u.hwnd) || winlist::is_minimized(&u) {
        return;
    }
    // Apps may take the front a moment after the action, and Windows may take
    // a moment to hand it back: go on until it has stayed with the user.
    let start = Instant::now();
    let mut calm = Instant::now();
    while start.elapsed() < Duration::from_millis(400) && calm.elapsed() < Duration::from_millis(40) {
        if winlist::foreground().is_some_and(|f| f.hwnd != u.hwnd && winlist::belongs(f.hwnd, t)) {
            winlist::activate(u.handle());
            calm = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(8));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_windows_are_followed_only_when_they_are_the_tasks() {
        let s = |ours, same_app, in_front, user_active, since| judge(&Seen { ours, same_app, in_front, user_active, since });
        // Its own dialog, even while the user types elsewhere.
        assert_eq!(s(true, true, false, true, 100), Verdict::Follow);
        // A second window of the same app: ours unless the user was active.
        assert_eq!(s(false, true, false, false, 4000), Verdict::Follow);
        assert_eq!(s(false, true, true, true, 100), Verdict::Tell);
        // Another app: only one that came forward right after the action.
        assert_eq!(s(false, false, true, false, 500), Verdict::Follow);
        assert_eq!(s(false, false, true, false, 9000), Verdict::Ignore);
        assert_eq!(s(false, false, true, true, 500), Verdict::Ignore);
        assert_eq!(s(false, false, false, false, 500), Verdict::Ignore);
    }

    #[test]
    fn clock_wraps() {
        assert!(after(5, u32::MAX - 5));
        assert!(!after(u32::MAX - 5, 5));
        assert!(!after(7, 7));
    }
}
