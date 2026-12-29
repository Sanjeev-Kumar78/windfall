//! The Windfall agent loop.
//!
//! observe (capture ∥ UIA) → build a compact turn → stream the plan → each
//! complete line: gate → execute → (next line keeps streaming) → settle → repeat.

pub mod exec;
pub mod focus;
pub mod housekeeping;
pub mod knowledge;
pub mod learn;
pub mod observe;
pub mod runlog;

use anyhow::{bail, Result};
use crossbeam_channel::unbounded;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windfall_core::command::Command;
use windfall_core::instant::{match_instant, named_press};
use windfall_core::intent;
use windfall_core::prompt::{self, Observation, PastTurn, TurnInput, TurnRequest};
use windfall_core::safety::{Gate, GateContext, Verdict};
use windfall_core::{elements, parse_line, Config, Element, LineSplitter, Mapping, Mode, Rect};
use windfall_llm::{Planner, Usage};
use windfall_win::overlay::{self, Shape};
use windfall_win::{hooks, input, uia, WindowInfo};

use exec::TurnCtx;
use observe::{ObserveOpts, Snapshot};

#[derive(Debug, Clone)]
pub enum Event {
    Status(String),
    Turn(u32),
    /// A planned line and what the gate said.
    Line { line: String, verdict: String },
    Result { line: String, result: String },
    Say(String),
    Answer(String),
    Done(String),
    Error(String),
    Usage { turn: Usage, total_in: u64, total_out: u64, cached: u64 },
}

/// The UI side: shows events and answers confirmations.
pub trait Ui: Send + Sync {
    fn event(&self, e: Event);
    /// Ask the user. Return true to allow. A headless UI returns false.
    fn confirm(&self, what: &str, timeout: Duration) -> bool;
}

#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub done: bool,
    pub summary: String,
    pub turns: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// What the last observation showed; `act` lines refer to it.
pub struct LastObs {
    pub mapping: Mapping,
    pub elements: Vec<Element>,
    pub target: Option<WindowInfo>,
    pub monitor: u32,
    pub region: Option<Rect>,
    pub grid: [u8; windfall_win::capture::GRID_LEN],
}

/// Saved task state when the user takes over mid-task (`resume`/`continue`).
struct PausedTask {
    task: String,
    history: Vec<PastTurn>,
    memory: Vec<String>,
    last_results: String,
    recipe_app: String,
    steps: Vec<String>,
}

pub struct Agent {
    pub cfg: Config,
    pub mode: Mode,
    gate: Gate,
    planner: Option<Box<dyn Planner>>,
    pub cancel: Arc<AtomicBool>,
    pub last: Option<LastObs>,
    last_instant: Option<(Vec<Command>, Instant)>,
    /// The last request Windfall's own model answered, for "that was wrong".
    last_own: Option<(String, Instant)>,
    /// Gemini Decision 2, for millisecond "what next?" decisions.
    decider: Option<Arc<windfall_llm::decision::Decider>>,
    paused: Option<PausedTask>,
    /// Background batches from one client keep their window this long between
    /// calls (None: each batch starts from the window in front, as Live does).
    pub keep_window: Option<Duration>,
    /// Short-lived cache of a verified non-risky pixel canvas surface:
    /// `(root_hwnd, child_hwnd, pid, rect, checked_at)`. Invalidated instantly
    /// if any popup/dialog/window covers `(x, y)` or after 2 seconds.
    canvas_cache: Option<(isize, isize, u32, Rect, Instant)>,
}

/// Drawing in Paint fails in ways the picture does not explain.
const PAINT_NOTE: &str = "Paint draws only on the white canvas: keep every X Y inside it. For a figure of joined lines choose Brushes (or Pencil) first. A line or shape from the Shapes group stays selected after its drag, and a drag that starts on it changes it: click an empty part of the canvas before the next one. For squares and triangles, the Rectangle and Triangle shapes need one drag each. Work out all parts first, then draw them all in one turn. Never draw a second version over the first: to start again, `press ctrl+a` then `press delete`. When every part of the task is in the picture once, done.";

/// Blender draws its own controls, so its Python console is the way in.
const BLENDER_NOTE: &str = "Blender: keys go to the area under the pointer. To model, open the Scripting workspace tab and use the Python Console: the dark area whose last line starts with `>>>` (not the log below it with rows of bpy.data text, and not the empty text editor). Click inside it, then `type` one-line commands ending in \\n; join steps with `;`. Your text must appear after `>>>` and new objects in the outliner at the top right; if not, you clicked the wrong area. The new-file scene already has a 2 m cube, a camera and a light. Seen from the camera, the front is -Y.";

fn result_line(line: &str, r: &Result<String>) -> String {
    match r {
        Ok(s) if s == "ok" => format!("ok {line}"),
        Ok(s) => format!("ok {line} ({s})"),
        Err(e) => format!("fail {line}: {e}"),
    }
}

impl Agent {
    pub fn new(cfg: Config, mode: Mode, planner: Option<Box<dyn Planner>>) -> Agent {
        let gate = Gate::new(cfg.safety.clone());
        if let Some(p) = &planner {
            // Pre-connect (TLS, model load) while the user is still typing.
            let _ = p; // warm is called by the owner on a thread; see `warm_planner`.
        }
        Agent { cfg, mode, gate, planner, cancel: Arc::new(AtomicBool::new(false)), last: None, last_instant: None, last_own: None, decider: None, paused: None, keep_window: None, canvas_cache: None }
    }

    pub fn set_planner(&mut self, p: Option<Box<dyn Planner>>) {
        self.planner = p;
    }

    pub fn set_decider(&mut self, d: Option<windfall_llm::decision::Decider>) {
        self.decider = d.map(Arc::new);
        if let Some(d) = self.decider.clone() {
            std::thread::spawn(move || d.warm());
        }
    }

    pub fn decider_mode(&self) -> Option<String> {
        self.decider.as_ref().map(|d| format!("{} ({})", d.model, d.mode))
    }

    pub fn planner_name(&self) -> Option<String> {
        self.planner.as_ref().map(|p| p.name())
    }

    /// Call once at start on a background thread.
    pub fn warm_planner(&self) {
        if let Some(p) = &self.planner {
            p.warm();
        }
    }

    fn opts(&self, monitor: Option<u32>, region: Option<Rect>) -> ObserveOpts {
        let edge = self.planner.as_ref().and_then(|p| p.preferred_long_edge()).unwrap_or(self.cfg.vision.max_long_edge);
        ObserveOpts {
            monitor,
            region,
            max_long_edge: edge.min(self.cfg.vision.max_long_edge),
            quality: self.cfg.vision.jpeg_quality,
            elements: self.cfg.vision.elements,
            max_elements: self.cfg.vision.max_elements,
            set_of_marks: self.cfg.vision.set_of_marks,
            ocr_fallback: self.cfg.vision.ocr_fallback,
            occluded_window: self.mode == Mode::Background,
        }
    }

    /// Observation for MCP clients and the UI: JPEG + text description.
    pub fn observe_now(&mut self, monitor: Option<u32>) -> Result<(Vec<u8>, String)> {
        let (jpeg, text) = self.observe_now_opts(monitor, None, false)?;
        Ok((jpeg.unwrap_or_default(), text))
    }

    /// Observation with optional native-resolution crop (`region_img` in last
    /// screenshot coordinates) and `delta` mode (emits element delta and omits
    /// the JPEG when the screen is unchanged).
    pub fn observe_now_opts(
        &mut self,
        monitor: Option<u32>,
        region_img: Option<Rect>,
        delta: bool,
    ) -> Result<(Option<Vec<u8>>, String)> {
        let phys_region = match (region_img, self.last.as_ref()) {
            (Some(r), Some(prev)) => {
                let (x1, y1) = prev.mapping.to_screen(r.x, r.y).map_err(|e| anyhow::anyhow!("{e}"))?;
                let (x2, y2) = prev
                    .mapping
                    .to_screen((r.x + r.w - 1).max(r.x), (r.y + r.h - 1).max(r.y))
                    .map_err(|e| anyhow::anyhow!("{e}"))?;
                Some(Rect::new(x1.min(x2), y1.min(y2), (x2 - x1).abs() + 1, (y2 - y1).abs() + 1))
            }
            // An action cleared the last picture: the same display is still meant.
            (Some(r), None) => {
                self.aim_at(monitor)?;
                self.last.as_ref().map(|l| l.mapping.to_screen_rect(&r)).filter(|r| !r.is_empty())
            }
            (None, _) => None,
        };
        let target_mon = monitor.or_else(|| region_img.and_then(|_| self.last.as_ref().map(|l| l.monitor)));
        let snap = observe::observe(&self.opts(target_mon, phys_region))?;
        let prev_same = self.last.as_ref().filter(|p| p.monitor == snap.monitor.index && p.region == snap.region);
        let diff = prev_same.map(|p| {
            windfall_win::capture::diff_grids(&p.grid, &snap.grid, snap.mapping.image_w, snap.mapping.image_h)
        });
        let (text, unchanged_all) = if let (true, Some(prev), Some(d)) = (delta, prev_same, diff) {
            let el_delta = elements_delta(&prev.elements, &snap.elements, &snap.mapping, 40);
            let same = d.changed_cells == 0 && el_delta.is_empty();
            let mut out = self.describe_header(&snap, diff);
            if el_delta.is_empty() {
                out.push_str("Elements: unchanged.\n");
            } else {
                out.push_str("Elements delta (+ added, - removed, ~ changed):\n");
                out.push_str(&el_delta);
            }
            (out, same)
        } else {
            let mut out = self.describe_header(&snap, diff);
            let t = elements::table(&snap.elements, &snap.mapping, self.cfg.vision.max_elements);
            if t.is_empty() {
                out.push_str("Elements: none; use coordinates.\n");
            } else {
                out.push_str("Elements (#N role \"name\" =value x,y; * focused):\n");
                out.push_str(&t);
            }
            (out, false)
        };
        let jpeg = if unchanged_all { None } else { Some(snap.image.jpeg.clone()) };
        self.remember(&snap);
        Ok((jpeg, text))
    }

    /// X Y in the next lines are on display `n` (None: the one with the target
    /// window), at the size a screenshot of it has. Known controls keep their
    /// places: those are in screen pixels.
    pub fn aim_at(&mut self, n: Option<u32>) -> Result<()> {
        let mut look = self.quick_look()?;
        if let Some(n) = n {
            let m = observe::find_display(&windfall_win::capture::monitors(), n)?;
            look.mapping = Mapping::fit(m.rect, self.opts(None, None).max_long_edge);
            look.monitor = n;
            overlay::set_display(m.rect);
        }
        if let Some(old) = self.last.take() {
            look.elements = old.elements;
            look.target = old.target;
        }
        self.last = Some(look);
        Ok(())
    }

    fn remember(&mut self, s: &Snapshot) {
        overlay::set_display(s.monitor.rect);
        self.last = Some(LastObs {
            mapping: s.mapping,
            elements: s.elements.clone(),
            target: s.target.clone(),
            monitor: s.monitor.index,
            region: s.region,
            grid: s.grid,
        });
    }

    fn describe_header(&self, s: &Snapshot, diff: Option<windfall_win::capture::VisualDiff>) -> String {
        let (app, title) = s.target.as_ref().map(|t| (t.exe.clone(), elements::sanitize(&t.title, 80))).unwrap_or_default();
        let zoom = if s.region.is_some() { " (zoomed region)" } else { "" };
        let id = s.target.as_ref().map(|t| format!("W{} ", windfall_win::winlist::number(t))).unwrap_or_default();
        let mut out = format!(
            "Front: {id}{app} \"{title}\". {}, screenshot {}x{}{zoom}. Mode: {}.\n",
            observe::display_words(&windfall_win::capture::monitors(), s.monitor.index), s.mapping.image_w, s.mapping.image_h, self.mode
        );
        // Asked for one display while the user works on another: say so.
        if let Some(t) = observe::target_window() {
            let (x, y) = t.rect.center();
            let at = windfall_win::capture::monitor_at(x, y).index;
            if at != s.monitor.index && !windfall_win::winlist::is_minimized(&t) {
                out.push_str(&format!(
                    "Note: the window in use, {} \"{}\", is on display {at}, not in this picture; observe display {at} to see it or draw on it.\n",
                    t.exe,
                    elements::sanitize(&t.title, 60)
                ));
            }
        }
        if let Some(d) = diff {
            if d.changed_cells == 0 {
                out.push_str("Diff: unchanged (0.0%).\n");
            } else if let Some(b) = d.bbox {
                out.push_str(&format!(
                    "Diff: changed {:.1}% (box {},{}..{},{}).\n",
                    d.changed_pct, b.x, b.y, b.x + b.w, b.y + b.h
                ));
            }
        }
        if let Some(n) = focus::news(s.target.as_ref()) {
            out.push_str(&format!("Note: {n}.\n"));
        }
        let others = observe::other_windows(s.target.as_ref(), 8);
        if !others.is_empty() {
            out.push_str(&format!("Other windows (switch \"W3\" or \"name\" to act in one): {}\n", elements::sanitize(&others, 600)));
        }
        if !s.excluded.is_empty() {
            let list: Vec<String> = s
                .excluded
                .iter()
                .take(4)
                .map(|w| {
                    let r = s.mapping.to_image_rect(&w.rect);
                    let app = w.exe.trim_end_matches(".exe");
                    let t = elements::sanitize(&w.title, 40);
                    if t.is_empty() {
                        format!("{app} ({},{}..{},{})", r.x, r.y, r.x + r.w, r.y + r.h)
                    } else {
                        format!("{app} \"{t}\" ({},{}..{},{})", r.x, r.y, r.x + r.w, r.y + r.h)
                    }
                })
                .collect();
            out.push_str(&format!(
                "Capture-excluded overlay(s) (hidden from screenshot by Windows; ask user to click or use app hotkey): {}\n",
                list.join("; ")
            ));
        }
        out
    }

    fn gate_check(&self, cmd: &Command, elements: &[Element], target: Option<&WindowInfo>) -> Verdict {
        let focused = if matches!(cmd, Command::Type { target: None, .. } | Command::Press { .. }) && self.mode.acts() {
            match target.filter(|t| self.mode == Mode::Background && !windfall_win::winlist::foreground().is_some_and(|f| windfall_win::winlist::belongs(f.hwnd, t.hwnd))) {
                // Keys go to this window, not to the one the user is typing in.
                Some(t) => elements.iter().find(|e| e.focused).cloned().or_else(|| uia::element_of(windfall_win::background::key_window(t.handle()).0 as isize)),
                None => uia::focused(),
            }
        } else {
            None
        };
        let held = input::held_keys();
        let cx = GateContext {
            mode: self.mode,
            app: target.map(|t| t.exe.as_str()).unwrap_or(""),
            elements,
            focused: focused.as_ref(),
            secure_desktop: windfall_win::desktop::secure_desktop_active(),
            held: &held,
        };
        self.gate.check(cmd, &cx)
    }

    /// Gate + confirm + execute one command. Returns the result line for the model.
    fn run_command(&mut self, cmd: &Command, ctx: &TurnCtx, ui: &dyn Ui, log: &mut runlog::RunLog) -> String {
        // "latest screenshot" becomes a real path first, so that is what the
        // user is asked about and what is attached.
        let resolved = match cmd {
            Command::Attach { path } => match windfall_win::attach::resolve(path) {
                Ok(p) => Some(Command::Attach { path: p.display().to_string() }),
                Err(e) => {
                    let r = format!("fail {cmd}: {e}");
                    ui.event(Event::Line { line: cmd.to_string(), verdict: "allow".into() });
                    ui.event(Event::Result { line: cmd.to_string(), result: r.clone() });
                    return r;
                }
            },
            _ => None,
        };
        let cmd = resolved.as_ref().unwrap_or(cmd);
        let line = cmd.to_string();
        let mut verdict = self.gate_check(cmd, ctx.elements, ctx.target);
        // Pixel clicks: refuse blind clicks inside capture-excluded overlays
        // (hidden from screenshots by Windows), then check the actual control
        // under the point with a short-lived safe-canvas fast path.
        if verdict == Verdict::Allow && self.mode.acts() {
            if let Command::Click { at: t @ windfall_core::Target::Point(..), .. } = cmd {
                if let Ok((x, y)) = exec::point(ctx, t) {
                    if let Some(ex) = windfall_win::winlist::capture_excluded_at(x, y) {
                        let ex_title = elements::sanitize(&ex.title, 40);
                        let label = if ex_title.is_empty() { ex.exe.clone() } else { format!("{} \"{ex_title}\"", ex.exe) };
                        verdict = Verdict::Deny(format!(
                            "point is inside capture-excluded overlay {label} (hidden from screenshot by Windows); ask the user to click it directly or use the app's hotkey"
                        ));
                    } else {
                        // Background clicks go to the task's window even under others.
                        let win = ctx.target.filter(|_| self.mode == Mode::Background).map(|t| t.hwnd);
                        let hit = match win {
                            Some(h) => windfall_win::winlist::within(h, x, y),
                            None => windfall_win::winlist::target_at(x, y),
                        };
                        let cache_hit = match (&self.canvas_cache, &hit) {
                            (Some((c_root, c_child, c_pid, c_rect, at)), Some((ch, tw))) => {
                                at.elapsed() < Duration::from_secs(2)
                                    && *c_root == tw.hwnd
                                    && *c_child == ch.0 as isize
                                    && *c_pid == tw.pid
                                    && interior_contains(*c_rect, x, y, 16)
                            }
                            _ => false,
                        };
                        if !cache_hit {
                            let child = match windfall_win::winlist::root_at(x, y) {
                                Some(w) if win.is_some() || w.is_windfall() => hit.as_ref().map(|(h, tw)| (h.0 as isize, win.unwrap_or(tw.hwnd))),
                                _ => None,
                            };
                            let under = uia::hit_test_risky(x, y, child);
                            verdict = self.gate.check_under(under.as_ref());
                            if verdict == Verdict::Allow {
                                if let Some((ch, tw)) = hit {
                                    let is_canvas_app = matches!(tw.exe.as_str(), "mspaint.exe" | "blender.exe");
                                    let safe_surface = under.as_ref().map_or(is_canvas_app, |u| {
                                        !u.password
                                            && !windfall_core::safety::is_sensitive_field(&u.name)
                                            && !windfall_core::safety::is_risky_name(&u.name)
                                            && u.rect.w >= 200
                                            && u.rect.h >= 200
                                            && (u.role == "img" || (is_canvas_app && matches!(u.role.as_str(), "pane" | "custom")))
                                    });
                                    if safe_surface {
                                        let rect = under.as_ref().map(|u| u.rect).unwrap_or(tw.rect);
                                        if interior_contains(rect, x, y, 16) {
                                            self.canvas_cache = Some((tw.hwnd, ch.0 as isize, tw.pid, rect, Instant::now()));
                                        }
                                    } else {
                                        self.canvas_cache = None;
                                    }
                                }
                            } else {
                                self.canvas_cache = None;
                            }
                        }
                    }
                }
            }
        }
        let vtext = match &verdict {
            Verdict::Allow => "allow".to_string(),
            Verdict::Confirm(w) => format!("confirm: {w}"),
            Verdict::Deny(w) => format!("deny: {w}"),
        };
        ui.event(Event::Line { line: line.clone(), verdict: vtext.clone() });
        let started = Instant::now();
        let result = match verdict {
            Verdict::Deny(why) => format!("denied {line}: {why}"),
            Verdict::Confirm(what) if self.mode.acts() => {
                if let Ok((x, y)) = exec::point(ctx, &match cmd {
                    Command::Click { at, .. } => *at,
                    Command::PressElement { id } | Command::Type { target: Some(id), .. } => windfall_core::Target::Element(*id),
                    _ => windfall_core::Target::Point(-9999, -9999),
                }) {
                    overlay::show(Shape::Marker { x, y, label: format!("Confirm: {what}"), warn: true }, Some(Duration::from_secs(self.cfg.safety.confirm_timeout_s.max(5))));
                }
                ui.event(Event::Status(format!("Waiting for you: {what}")));
                let ok = ui.confirm(&what, Duration::from_secs(self.cfg.safety.confirm_timeout_s.max(5)));
                overlay::clear();
                if ok && !hooks::stop_requested() {
                    result_line(&line, &exec::execute(cmd, ctx))
                } else {
                    format!("declined {line}: the user did not confirm ({what})")
                }
            }
            _ => result_line(&line, &exec::execute(cmd, ctx)),
        };
        log.command(&line, &vtext, &result, started.elapsed().as_millis() as u64);
        ui.event(Event::Result { line, result: result.clone() });
        result
    }

    /// Run command lines directly (MCP `act`, instant commands). Uses the last
    /// observation's mapping and elements; observes first if there is none.
    /// Run a batch of command lines from a client (MCP, Live).
    ///
    /// - Holds the desktop lock, so batches from two clients never interleave.
    /// - `[role "name"]` targets (`press [btn "Save"]`, `type [edit "Name"] "x"`,
    ///   `[* "Rename"]` for any role) are found in a fresh UI Automation read
    ///   when the line runs, waiting up to 3 s for them to appear: a batch
    ///   stays correct after a step opens a menu or dialog, without a screenshot.
    /// - The first failed line stops the batch (later lines assumed it worked).
    pub fn act_lines(&mut self, text: &str, ui: &dyn Ui) -> Vec<String> {
        // Never call hooks::reset() here: a queued client must not wipe an Esc-twice stop.
        let lock = match windfall_win::gui_lock::acquire(Duration::from_secs(30)) {
            Ok(l) => l,
            Err(e) => return vec![format!("fail: {e}")],
        };
        if hooks::stop_requested() || self.cancel.load(Ordering::SeqCst) {
            return vec!["stopped by the user (Esc twice)".into()];
        }
        let _guard = input::ReleaseGuard;
        struct WatchGuard(bool);
        impl Drop for WatchGuard {
            fn drop(&mut self) {
                if self.0 {
                    hooks::set_watch(false);
                }
            }
        }
        let _watch = WatchGuard(self.mode == Mode::Drive);
        if self.mode == Mode::Drive {
            hooks::set_watch(true);
        }
        let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("//")).collect();
        // Only built-in commands ("scroll down", "window minimize"): no screenshot.
        if let Some(cmds) = lines.iter().map(|l| built_in(l)).collect::<Option<Vec<_>>>().filter(|c| !c.is_empty() && self.mode != Mode::Guide) {
            let mut log = runlog::RunLog::open("act");
            let cmds = cmds.concat();
            let _hold = (self.mode == Mode::Background).then(|| focus::batch(None, self.keep_window));
            let mut out = self.run_instant(&cmds, ui, &mut log);
            if out.len() < cmds.len() {
                out.push(format!("skipped the {} later lines: they assumed this one worked", cmds.len() - out.len()));
            }
            self.last = None;
            return out;
        }
        if self.last.is_none() {
            if let Err(e) = self.observe_now(None) {
                return vec![format!("fail observe: {e}")];
            }
        }
        // Lines act in the window that was looked at, wherever the user goes.
        let _hold = (self.mode == Mode::Background).then(|| focus::batch(self.last.as_ref().and_then(|l| l.target.as_ref()), self.keep_window));
        let mut out = Vec::new();
        if lock.waited > Duration::from_millis(300) {
            out.push(format!("ok waited {:.1} s for another client to finish acting", lock.waited.as_secs_f32()));
            // Another client changed the screen meanwhile.
            let _ = self.refresh_elements();
        }
        let mut log = runlog::RunLog::open("act");
        for (i, raw) in lines.iter().enumerate() {
            if hooks::stop_requested() || self.cancel.load(Ordering::SeqCst) {
                out.push("stopped by the user (Esc twice / Pause)".into());
                if i + 1 <= lines.len() {
                    out.push(format!("skipped the {} remaining lines after emergency stop", lines.len() - i));
                }
                break;
            }
            if self.mode == Mode::Drive && hooks::takeover() {
                out.push("paused: you moved the mouse or typed".into());
                break;
            }
            // `expect …`: a local check, no screenshot and no model.
            if let Some(rest) = raw.strip_prefix("expect ").or_else(|| raw.strip_prefix("Expect ")) {
                let r = match self.check_expect(rest.trim(), Duration::from_secs(3)) {
                    Ok(s) => format!("ok expect {rest} ({s})"),
                    Err(e) => format!("fail expect {rest}: {e}"),
                };
                let failed = r.starts_with("fail");
                out.push(r);
                if failed {
                    if i + 1 < lines.len() {
                        out.push(format!("skipped the {} later lines: they assumed this one worked", lines.len() - i - 1));
                    }
                    break;
                }
                continue;
            }
            let line = if names_target(raw) {
                match self.bind_fresh(raw, Duration::from_secs(3)) {
                    Ok(l) => l,
                    Err(e) => {
                        out.push(format!("fail {raw}: {e}"));
                        if i + 1 < lines.len() {
                            out.push(format!("skipped the {} later lines: they assumed this one worked", lines.len() - i - 1));
                        }
                        break;
                    }
                }
            } else {
                raw.to_string()
            };
            let Some(cmd) = parse_line(&line) else { continue };
            if let Command::Monitor { index } = cmd {
                match self.aim_at(Some(index)) {
                    Ok(()) => {
                        out.push(format!("ok monitor {index} (X Y in later lines are on display {index})"));
                        continue;
                    }
                    Err(e) => {
                        out.push(format!("fail {line}: {e}"));
                        break;
                    }
                }
            }
            if let (Command::Unknown { .. }, Some(cmds)) = (&cmd, windfall_core::instant::plain(&line, (640, 360)).filter(|_| self.mode != Mode::Guide)) {
                // A plain phrase in the middle of a batch.
                let res = self.run_instant(&cmds, ui, &mut log);
                let failed = res.iter().any(|r| !r.starts_with("ok"));
                out.extend(res);
                if failed {
                    break;
                }
                let _ = self.refresh_elements();
                continue;
            }
            let r = self.run_cmds_log(std::slice::from_ref(&cmd), ui, &mut log).pop().unwrap_or_default();
            let failed = !r.starts_with("ok");
            out.push(r);
            if failed {
                if i + 1 < lines.len() {
                    out.push(format!("skipped the {} later lines: they assumed this one worked", lines.len() - i - 1));
                }
                break;
            }
            // A new window is in front: later lines act there.
            if matches!(cmd, Command::Switch { .. } | Command::Open { .. }) {
                let _ = self.refresh_elements();
            }
        }
        drop(lock);
        out
    }

    /// Re-read the target window's controls through UI Automation only (no
    /// screenshot, ~0.2 s). Coordinates keep the last screenshot's mapping.
    pub fn refresh_elements(&mut self) -> Result<()> {
        focus::follow();
        let target = observe::target_window();
        let Some(last) = self.last.as_mut() else { bail!("no observation yet") };
        let els = match &target {
            Some(t) => windfall_win::uia::snapshot(t.hwnd, self.cfg.vision.max_elements)?,
            None => Vec::new(),
        };
        last.elements = els;
        last.target = target;
        Ok(())
    }

    /// Check the screen locally, waiting up to `wait` for it to become true:
    /// `title "text"` (front window title contains), `app "chrome"`,
    /// `[role "name"]` (control present), `gone [role "name"]` (absent),
    /// `value [role "name"] "text"` (field contains). Cheaper and more honest
    /// than asking a model whether an action worked.
    fn check_expect(&mut self, spec: &str, wait: Duration) -> Result<String> {
        let low = spec.trim().to_ascii_lowercase();
        if low == "changed" || low == "unchanged" {
            let l = self.last.as_ref().ok_or_else(|| anyhow::anyhow!("observe first before expect {low}"))?;
            let (base_grid, rect, iw, ih) = (l.grid, l.mapping.source, l.mapping.image_w, l.mapping.image_h);
            // Scope diffing to the front target window so background terminal scrolling
            // behind a small floating window never triggers a false positive.
            let roi = l.target.as_ref().and_then(|t| {
                if t.rect.is_empty() || t.class == "Progman" || t.class == "WorkerW" {
                    return None;
                }
                let inter = t.rect.intersect(&rect);
                if inter.is_empty() || inter == rect {
                    return None;
                }
                let gw = windfall_win::capture::GRID_W;
                let gh = windfall_win::capture::GRID_H;
                let x0 = ((inter.x - rect.x).max(0) as usize * gw / rect.w.max(1) as usize).min(gw - 1);
                let y0 = ((inter.y - rect.y).max(0) as usize * gh / rect.h.max(1) as usize).min(gh - 1);
                let x1 = (((inter.x + inter.w - rect.x).max(0) as usize * gw + rect.w.max(1) as usize - 1) / rect.w.max(1) as usize).clamp(x0 + 1, gw);
                let y1 = (((inter.y + inter.h - rect.y).max(0) as usize * gh + rect.h.max(1) as usize - 1) / rect.h.max(1) as usize).clamp(y0 + 1, gh);
                Some((x0, y0, x1, y1))
            });
            let label = if roi.is_some() { "window" } else { "screen" };
            let start = Instant::now();
            loop {
                let frame = windfall_win::capture::capture(rect)?;
                let (cur_grid, _) = frame.grid_and_hash();
                let diff = windfall_win::capture::diff_grids_roi(&base_grid, &cur_grid, iw, ih, roi);
                let ok = if low == "changed" { diff.changed_pct >= 0.5 } else { diff.changed_pct < 0.5 };
                if ok {
                    return Ok(format!("{label} {:.1}% changed", diff.changed_pct));
                }
                if start.elapsed() >= wait {
                    bail!("{label} {:.1}% changed after {:.0} s", diff.changed_pct, wait.as_secs_f32());
                }
                std::thread::sleep(Duration::from_millis(80));
            }
        }
        let (kind, rest) = match spec.split_once(char::is_whitespace) {
            Some((k, r)) if matches!(k, "title" | "app" | "gone" | "value") => (k, r.trim()),
            _ => ("shows", spec),
        };
        let quoted = |s: &str| -> Option<String> {
            let a = s.find('"')?;
            let b = s[a + 1..].find('"')? + a + 1;
            Some(s[a + 1..b].to_string())
        };
        let named = |s: &str| -> Option<(String, String, String)> {
            let a = s.find('[')?;
            let b = s[a..].find("\"]")? + a;
            let (role, name) = s[a + 1..b].split_once(" \"")?;
            Some((role.trim().to_string(), name.to_string(), s[b + 2..].trim().to_string()))
        };
        let start = Instant::now();
        loop {
            self.refresh_elements()?;
            let l = self.last.as_ref().expect("observed");
            let (exe, title) = l.target.as_ref().map(|t| (t.exe.clone(), t.title.clone())).unwrap_or_default();
            let (ok, seen) = match kind {
                "title" => {
                    let want = quoted(rest).ok_or_else(|| anyhow::anyhow!("expect title \"text\""))?;
                    (windfall_win::winlist::norm_title(&title).contains(&windfall_win::winlist::norm_title(&want)), format!("front title is \"{}\"", elements::sanitize(&title, 60)))
                }
                "app" => {
                    let want = quoted(rest).unwrap_or_else(|| rest.to_string()).to_lowercase();
                    (exe.contains(want.trim_end_matches(".exe")), format!("front app is {exe}"))
                }
                "gone" | "shows" => {
                    let (role, name, _) = named(rest).ok_or_else(|| anyhow::anyhow!("expect [role \"name\"]"))?;
                    let found = find_named(&l.elements, &role, &name).is_some();
                    (found == (kind == "shows"), if found { format!("[{role} \"{name}\"] is there") } else { format!("no [{role} \"{name}\"]") })
                }
                _ => {
                    let (role, name, tail) = named(rest).ok_or_else(|| anyhow::anyhow!("expect value [role \"name\"] \"text\""))?;
                    let want = quoted(&tail).unwrap_or_default().to_lowercase();
                    let v = find_named(&l.elements, &role, &name).and_then(|id| l.elements.iter().find(|e| e.id == id)).and_then(|e| e.value.clone());
                    (v.as_deref().is_some_and(|v| v.to_lowercase().contains(&want)), format!("value is {:?}", v.map(|v| elements::sanitize(&v, 60))))
                }
            };
            if ok {
                return Ok(seen);
            }
            if start.elapsed() >= wait {
                bail!("{seen} after {:.0} s", wait.as_secs_f32());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// Bind every `[role "name"]` in `line` to `#N` in a fresh read, waiting for it.
    fn bind_fresh(&mut self, line: &str, wait: Duration) -> Result<String> {
        let start = Instant::now();
        loop {
            self.refresh_elements()?;
            let els = self.last.as_ref().map(|l| l.elements.clone()).unwrap_or_default();
            if let Some(l) = learn::bind_names(line, &|role, name| find_to_act(&els, role, name)) {
                return Ok(l);
            }
            if start.elapsed() >= wait {
                bail!("not on screen after {:.0} s (no matching control in {} \"{}\")", wait.as_secs_f32(),
                    self.last.as_ref().and_then(|l| l.target.as_ref()).map(|t| t.exe.clone()).unwrap_or_default(),
                    self.last.as_ref().and_then(|l| l.target.as_ref()).map(|t| elements::sanitize(&t.title, 50)).unwrap_or_default());
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    /// Controls only, as text: the fast look between actions (no screenshot).
    pub fn elements_now(&mut self) -> Result<String> {
        if self.last.is_none() {
            return self.observe_now(None).map(|(_, t)| t);
        }
        self.refresh_elements()?;
        let l = self.last.as_ref().expect("observed");
        let (app, title) = l.target.as_ref().map(|t| (t.exe.clone(), elements::sanitize(&t.title, 80))).unwrap_or_default();
        let t = elements::table(&l.elements, &l.mapping, self.cfg.vision.max_elements);
        Ok(format!(
            "Front: {app} \"{title}\". Controls only (no new screenshot; X Y still refer to the last one).\n{}",
            if t.is_empty() { "Elements: none.\n".to_string() } else { format!("Elements (#N role \"name\" =value x,y; * focused):\n{t}") }
        ))
    }

    /// Replay a recipe step by step: each named element is found again in a
    /// fresh snapshot, and every step goes through the safety gate. Returns
    /// seconds taken, or the failing step (1-based) and why.
    fn replay(&mut self, r: &knowledge::Recipe, ui: &dyn Ui) -> std::result::Result<f32, (usize, String)> {
        let start = Instant::now();
        ui.event(Event::Status(format!("Replaying {} learned steps (no model)", r.steps.len())));
        overlay::status(Some("Replaying what worked before"));
        let out = (|| {
            let mut app_checked = r.app.is_empty();
            for (i, step) in r.steps.iter().enumerate() {
                let k = i + 1;
                if hooks::stop_requested() || self.cancel.load(Ordering::SeqCst) {
                    return Err((k, "stopped".to_string()));
                }
                let step_low = step.trim_start().to_ascii_lowercase();
                let opens_app = step_low.starts_with("open ") || step_low.starts_with("reveal ");
                let mut bound = None;
                for _ in 0..5 {
                    self.observe_now(None).map_err(|e| (k, e.to_string()))?;
                    if !app_checked && !opens_app {
                        let now_exe = self.last.as_ref().and_then(|l| l.target.as_ref()).map(|t| t.exe.as_str()).unwrap_or("");
                        if !now_exe.eq_ignore_ascii_case(&r.app) {
                            return Err((k, format!("expected app {}, saw {now_exe}", r.app)));
                        }
                        app_checked = true;
                    }
                    let els = self.last.as_ref().map(|l| l.elements.clone()).unwrap_or_default();
                    if let Some(line) = learn::bind_names(step, &|role, name| learn::find_element(&els, role, name)) {
                        bound = Some(line);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(600));
                }
                let line = bound.ok_or_else(|| (k, format!("`{step}` is not on screen")))?;
                let cmd = parse_line(&line).ok_or_else(|| (k, format!("cannot read `{step}`")))?;
                if let Command::Switch { name } = &cmd {
                    let n = windfall_win::winlist::find_windows(name).len();
                    if n > 1 {
                        return Err((k, format!("{n} open windows are called \"{name}\"")));
                    }
                }
                let res = self.run_cmds(std::slice::from_ref(&cmd), ui);
                let first = res.first().cloned().unwrap_or_default();
                if !first.starts_with("ok") || first.contains("no press action") {
                    return Err((k, first.chars().take(120).collect()));
                }
                if opens_app {
                    // The step opened the app itself and saw its window.
                    app_checked = true;
                }
                let pause = if matches!(cmd, Command::Open { .. } | Command::Reveal { .. }) { 700 } else { 350 };
                std::thread::sleep(Duration::from_millis(pause));
            }
            Ok(start.elapsed().as_secs_f32())
        })();
        overlay::status(None);
        out
    }

    /// One small model call after a hard task: up to two lessons for next
    /// time, filtered for anything unsafe. Returns how many were kept.
    fn reflect(&mut self, task: &str, app: &str, done: bool, steps: &[String], failures: &[String]) -> usize {
        let Some(mut planner) = self.planner.take() else { return 0 };
        let system = "You improve a Windows automation agent. From the run below, write at most 2 short, general lessons that would make this kind of task faster or more reliable next time in this app: where things are, which control or shortcut works, what to avoid. One per line as: lesson \"...\". No personal data, no file contents, nothing about sending, paying, deleting or passwords. If nothing is worth keeping, write: none".to_string();
        let text = format!(
            "Task: {}\nApp: {app}\nResult: {}\nSteps that worked:\n{}\nSteps that failed:\n{}",
            sanitize_note(task),
            if done { "done" } else { "not finished" },
            steps.iter().take(25).map(|s| format!("- {s}")).collect::<Vec<_>>().join("\n"),
            failures.iter().take(10).map(|s| format!("- {s}")).collect::<Vec<_>>().join("\n"),
        );
        let req = TurnRequest {
            system,
            messages: vec![windfall_core::prompt::Msg { role: windfall_core::prompt::Role::User, text, image: None }],
            max_output_tokens: 200,
            effort: "low".into(),
        };
        let mut out = String::new();
        let r = planner.plan(&req, &mut |d| {
            out.push_str(d);
            out.len() < 4000
        });
        self.planner = Some(planner);
        if r.is_err() {
            return 0;
        }
        out.lines()
            .filter_map(|l| parse_lesson_line(l))
            .filter(|l| learn::safe_reflection(l))
            .take(2)
            .filter(|l| learn::add_lesson(l, app, "self").is_ok())
            .count()
    }

    fn run_cmds(&mut self, cmds: &[Command], ui: &dyn Ui) -> Vec<String> {
        let mut log = runlog::RunLog::open("act");
        self.run_cmds_log(cmds, ui, &mut log)
    }

    fn run_cmds_log(&mut self, cmds: &[Command], ui: &dyn Ui, log: &mut runlog::RunLog) -> Vec<String> {
        let last = self.last.take();
        let (mapping, elements, target) = match &last {
            Some(l) => (l.mapping, l.elements.clone(), l.target.clone()),
            None => return vec!["fail: no observation".into()],
        };
        let mut out = Vec::new();
        for cmd in cmds {
            if hooks::stop_requested() {
                out.push("stopped by the user".into());
                break;
            }
            let ctx = TurnCtx { mode: self.mode, map: &mapping, elements: &elements, target: target.as_ref() };
            let r = if cmd.acts() {
                self.run_command(cmd, &ctx, ui, log)
            } else if cmd.is_guide() {
                result_line(&cmd.to_string(), &exec::draw(cmd, &ctx))
            } else if let Command::Wait { ms } = cmd {
                std::thread::sleep(Duration::from_millis(*ms as u64));
                format!("ok wait {ms}")
            } else if let Command::Unknown { line, why } = cmd {
                format!("unknown {line}: {why}")
            } else {
                format!("ok {cmd}")
            };
            out.push(r);
        }
        input::release_all();
        self.last = last;
        out
    }

    /// The target window and coordinate map without a screenshot (~1 ms), for
    /// commands that need no look at the screen. `last` is not touched.
    fn quick_look(&self) -> Result<LastObs> {
        if windfall_win::desktop::secure_desktop_active() || windfall_win::winlist::foreground().is_some_and(|w| w.exe.eq_ignore_ascii_case("lockapp.exe")) {
            bail!("secure_desktop: the PC is locked or Windows is showing a secure prompt");
        }
        let target = observe::target_window();
        let monitor = match &target {
            Some(t) => {
                let (x, y) = t.rect.center();
                windfall_win::capture::monitor_at(x, y)
            }
            None => windfall_win::capture::monitor_at(0, 0),
        };
        overlay::set_display(monitor.rect);
        let mapping = Mapping::fit(monitor.rect, self.opts(None, None).max_long_edge);
        Ok(LastObs { mapping, elements: Vec::new(), target, monitor: monitor.index, region: None, grid: [0; windfall_win::capture::GRID_LEN] })
    }

    /// Run built-in commands: no model and no screenshot. The window is looked
    /// up again for each one, so "minimize chrome" acts on Chrome. Every
    /// command still passes the safety gate. Stops at the first failure.
    fn run_instant(&mut self, cmds: &[Command], ui: &dyn Ui, log: &mut runlog::RunLog) -> Vec<String> {
        let mut out = Vec::new();
        for cmd in cmds {
            if hooks::stop_requested() || self.cancel.load(Ordering::SeqCst) {
                out.push("stopped by the user".into());
                break;
            }
            let look = match self.quick_look() {
                Ok(l) => l,
                Err(e) => {
                    out.push(format!("fail {cmd}: {e}"));
                    break;
                }
            };
            // Scroll the middle of the window, not of the screen.
            let cmd = match (cmd, &look.target) {
                (Command::Scroll { dir, notches, .. }, Some(t)) => {
                    let (x, y) = look.mapping.to_image_rect(&t.rect).center();
                    Command::Scroll {
                        x: x.clamp(0, look.mapping.image_w as i32 - 1),
                        y: y.clamp(0, look.mapping.image_h as i32 - 1),
                        dir: *dir,
                        notches: *notches,
                    }
                }
                (c, _) => c.clone(),
            };
            let ctx = TurnCtx { mode: self.mode, map: &look.mapping, elements: &look.elements, target: look.target.as_ref() };
            let r = self.run_command(&cmd, &ctx, ui, log);
            let failed = !r.starts_with("ok");
            out.push(r);
            if failed {
                break;
            }
        }
        input::release_all();
        out
    }

    /// "click Save": press the one control with exactly that name, without a
    /// model. None when nothing, or more than one thing, has the name.
    fn press_by_name(&mut self, name: &str, ui: &dyn Ui) -> Option<String> {
        let mut look = self.quick_look().ok()?;
        look.elements = uia::snapshot(look.target.as_ref()?.hwnd, self.cfg.vision.max_elements).ok()?;
        let id = only_named(&look.elements, name)?;
        let ctx = TurnCtx { mode: self.mode, map: &look.mapping, elements: &look.elements, target: look.target.as_ref() };
        let mut log = runlog::RunLog::open("act");
        Some(self.run_command(&Command::PressElement { id }, &ctx, ui, &mut log))
    }

    /// Run a task end to end.
    pub fn run_task(&mut self, task: &str, ui: &dyn Ui) -> Outcome {
        // Never call hooks::reset() here: callers must reset only on explicit user action.
        // One acting client at a time on this desktop (another task or batch waits).
        let _lock = match windfall_win::gui_lock::acquire(Duration::from_secs(120)) {
            Ok(l) => l,
            Err(e) => {
                ui.event(Event::Error(e.to_string()));
                return Outcome::default();
            }
        };
        if hooks::stop_requested() {
            ui.event(Event::Error("Stopped.".into()));
            return Outcome::default();
        }
        self.cancel.store(false, Ordering::SeqCst);
        let _guard = input::ReleaseGuard;
        // Background: this task keeps its own window while the user works.
        let _hold = (self.mode == Mode::Background).then(|| focus::begin(observe::target_window().as_ref()));
        let mut outcome = Outcome::default();
        let task = task.trim();
        if task.is_empty() {
            return outcome;
        }

        // Teaching: "remember …", "from now on …", "always/never …".
        if let Some((text, here)) = learn::parse_teaching(task) {
            let app = if here { self.last.as_ref().and_then(|l| l.target.clone()).or_else(observe::target_window).map(|t| t.exe).unwrap_or_default() } else { String::new() };
            match learn::add_lesson(&text, &app, "you") {
                Ok(l) => {
                    outcome.done = true;
                    outcome.summary = format!("Learned: {} ({})", l.text, if l.app == "*" { "all apps".to_string() } else { l.app.clone() });
                    ui.event(Event::Done(outcome.summary.clone()));
                }
                Err(e) => ui.event(Event::Error(e.to_string())),
            }
            return outcome;
        }

        // "That was wrong": the own model leaves that wording to the planner.
        let said = task.to_lowercase();
        if matches!(said.trim_end_matches(['.', '!']), "wrong" | "that was wrong" | "that's wrong" | "not that" | "not what i meant" | "that's not what i meant" | "galat" | "गलत") {
            if let Some((t, _)) = self.last_own.take().filter(|(_, at)| at.elapsed() < Duration::from_secs(120)) {
                if intent::unlearn(&t) {
                    outcome.done = true;
                    outcome.summary = format!("Sorry. I will ask the model next time you say \"{}\".", elements::sanitize(&t, 80));
                    ui.event(Event::Done(outcome.summary.clone()));
                    return outcome;
                }
            }
        }

        // Built-in commands: no model, no tokens, no screenshot.
        let asked = Instant::now();
        let instant = if matches!(task.to_lowercase().as_str(), "again" | "repeat" | "a little more" | "more") {
            self.last_instant.as_ref().filter(|(_, t)| t.elapsed() < Duration::from_secs(15)).map(|(c, _)| c.clone())
        } else {
            // Fixed phrases and Windfall's own model, for one command or a few simple steps.
            intent::understand(task, (640, 360))
        };
        if let Some(cmds) = instant.filter(|_| self.mode != Mode::Guide) {
            let mut log = runlog::RunLog::open("act");
            let res = self.run_instant(&cmds, ui, &mut log);
            // The screen changed: numbered elements from before no longer hold.
            self.last = None;
            let failed = res.iter().any(|r| !r.starts_with("ok"));
            // An app or window that is not there by that name may still be
            // something the model can find; anything else is a real answer.
            let not_found = failed && self.planner.is_some() && res.last().is_some_and(|r| r.starts_with("fail open") || r.starts_with("fail switch"));
            if !not_found {
                self.last_instant = Some((cmds, Instant::now()));
                self.last_own = match_instant(task, (640, 360)).is_none().then(|| (task.to_string(), Instant::now()));
                outcome.done = !failed;
                outcome.summary = format!("{} · {} ms, no model", res.iter().map(|r| in_words(r)).collect::<Vec<_>>().join("; "), asked.elapsed().as_millis());
                ui.event(if failed { Event::Error(outcome.summary.clone()) } else { Event::Done(outcome.summary.clone()) });
                return outcome;
            }
            ui.event(Event::Status("Not found by that name; asking the model".into()));
        } else if let Some(name) = named_press(task).or_else(|| intent::own_press(task)).filter(|_| self.mode.acts()) {
            if let Some(r) = self.press_by_name(&name, ui) {
                self.last = None;
                outcome.done = r.starts_with("ok");
                // A press that did not work is worth the model's look; a refusal is final.
                if outcome.done || !r.starts_with("fail") || self.planner.is_none() {
                    outcome.summary = format!("{} · {} ms, no model", in_words(&r), asked.elapsed().as_millis());
                    ui.event(if outcome.done { Event::Done(outcome.summary.clone()) } else { Event::Error(outcome.summary.clone()) });
                    return outcome;
                }
            }
        }

        let resuming = matches!(task.to_ascii_lowercase().as_str(), "resume" | "continue")
            .then(|| self.paused.take())
            .flatten();
        let active_task = resuming.as_ref().map(|p| p.task.clone()).unwrap_or_else(|| task.to_string());
        let task = active_task.as_str();

        // Done before? Replay the proven steps by name, without the model.
        let current_app = observe::target_window().map(|t| t.exe).unwrap_or_default();
        let mut replay_note: Option<String> = None;
        if resuming.is_none() && self.cfg.learn.replay && self.mode.acts() {
            if let Some(r) = learn::replay_candidate(task, &current_app) {
                match self.replay(&r, ui) {
                    Ok(secs) => {
                        let _ = knowledge::save_recipe_timed(task, &r.app, &r.steps, secs);
                        outcome.done = true;
                        outcome.summary = format!("Done from memory: {} steps in {:.1} s, no model call.", r.steps.len(), secs);
                        ui.event(Event::Done(outcome.summary.clone()));
                        return outcome;
                    }
                    Err((k, why)) => {
                        knowledge::recipe_failed(task, &r.app);
                        if hooks::stop_requested() || self.cancel.load(Ordering::SeqCst) {
                            ui.event(Event::Error("Stopped.".into()));
                            return outcome;
                        }
                        ui.event(Event::Status(format!("Replay stopped at step {k}: {why}; asking the model")));
                        replay_note = Some(sanitize_note(&format!(
                            "A replay of saved steps for this task stopped at step {k} ({why}). Steps before it are done; continue from the current screen."
                        )));
                    }
                }
            }
        }

        if self.planner.is_none() {
            ui.event(Event::Error("No model is set up. Pick one in Settings (or run with --provider).".into()));
            return outcome;
        }
        let mut log = runlog::RunLog::open(task);
        log.note(&format!("task {task:?} mode {} planner {}", self.mode, self.planner_name().unwrap_or_default()));
        let started = Instant::now();
        let (mut history, mut memory, mut last_results, mut recipe_app, mut steps) = match resuming {
            Some(p) => {
                ui.event(Event::Status(format!("Resuming paused task: {}", elements::sanitize(&p.task, 80))));
                (p.history, p.memory, p.last_results, p.recipe_app, p.steps)
            }
            None => (Vec::new(), Vec::new(), String::new(), String::new(), Vec::new()),
        };
        // Learned on this PC: a recipe from an earlier, similar task.
        if steps.is_empty() {
            if let Some(r) = knowledge::recall(task, &current_app) {
                ui.event(Event::Status(format!("Using what worked before for \"{}\"", r.task)));
                memory.push(knowledge::recipe_hint(&r));
            }
        }
        if let Some(n) = replay_note.take() {
            memory.push(n);
        }
        // Self-improvement bookkeeping.
        let mut used_lessons: std::collections::BTreeSet<u64> = Default::default();
        let mut pending_fail: Option<(String, String)> = None;
        let mut fixes: Vec<String> = Vec::new();
        let mut failures: Vec<String> = Vec::new();
        let mut decided_streak = 0u32;
        let mut maps: HashMap<String, Option<String>> = HashMap::new();
        let mut monitor: Option<u32> = None;
        let mut inspect: Option<Rect> = None;
        let mut prev_state: Option<(String, String, usize, String)> = None;
        let mut recent_actions: std::collections::VecDeque<(String, u64)> = std::collections::VecDeque::new();
        let mut repeats: HashMap<(String, u64), u32> = HashMap::new();
        let mut empty_turns = 0;
        let (mut total_in, mut total_out, mut total_cached) = (0u64, 0u64, 0u64);

        for turn in 1..=self.cfg.agent.max_turns {
            outcome.turns = turn;
            if hooks::stop_requested() || self.cancel.load(Ordering::SeqCst) {
                ui.event(Event::Error("Stopped.".into()));
                break;
            }
            if hooks::takeover() {
                self.paused = Some(PausedTask {
                    task: task.to_string(),
                    history,
                    memory,
                    last_results,
                    recipe_app: recipe_app.clone(),
                    steps: steps.clone(),
                });
                ui.event(Event::Error("Paused: you used the mouse or keyboard. Type 'resume' to continue.".into()));
                break;
            }
            if started.elapsed().as_secs() > self.cfg.agent.max_seconds {
                ui.event(Event::Error("Time limit reached.".into()));
                break;
            }
            ui.event(Event::Turn(turn));
            ui.event(Event::Status("Looking".into()));
            overlay::status(Some("Looking"));

            // ---- observe
            let region = inspect.take();
            let snap = match observe::observe(&self.opts(monitor, region)) {
                Ok(s) => s,
                Err(e) => {
                    let msg = e.to_string();
                    if msg.starts_with("secure_desktop") || msg.starts_with("black_frame") {
                        ui.event(Event::Status("Waiting: Windows is showing a secure or black screen".into()));
                        std::thread::sleep(Duration::from_secs(2));
                        continue;
                    }
                    ui.event(Event::Error(format!("Could not see the screen: {msg}")));
                    break;
                }
            };
            let target = snap.target.clone();
            let now_app = target.as_ref().map(|t| t.exe.clone()).unwrap_or_else(|| "desktop".into());
            let now_title = target.as_ref().map(|t| elements::sanitize(&t.title, 80)).unwrap_or_default();
            let now_focus = snap.elements.iter().find(|e| e.focused).map(|e| elements::sanitize(&e.name, 40)).unwrap_or_default();
            if let Some((pa, pt, pc, pf)) = prev_state.replace((now_app.clone(), now_title.clone(), snap.elements.len(), now_focus.clone())) {
                let mut diffs = Vec::new();
                if pa != now_app {
                    diffs.push(format!("app {pa}->{now_app}"));
                }
                if pt != now_title {
                    diffs.push(format!("title -> \"{now_title}\""));
                }
                let delta = snap.elements.len() as isize - pc as isize;
                if delta != 0 {
                    diffs.push(format!("controls {delta:+}"));
                }
                if pf != now_focus && !now_focus.is_empty() {
                    diffs.push(format!("focus \"{now_focus}\""));
                }
                if !diffs.is_empty() && !last_results.is_empty() {
                    last_results.push_str(&format!("\n[state diff: {}]", diffs.join(" | ")));
                }
            }
            let mut app_notes = target.as_ref().map(|t| self.cfg.notes_for(&t.exe)).unwrap_or_default();
            if let Some(t) = target.as_ref().filter(|t| t.exe == "blender.exe") {
                app_notes.push(BLENDER_NOTE.to_string());
                let r = snap.mapping.to_image_rect(&t.rect);
                app_notes.push(format!("In the standard Scripting layout `click {} {}` is inside the Python Console", r.x + r.w * 15 / 100, r.y + r.h * 60 / 100));
            }
            if let Some(t) = target.as_ref().filter(|t| t.exe == "mspaint.exe") {
                app_notes.push(PAINT_NOTE.to_string());
                // The canvas is not a control, so its place is not in the list.
                let (x, y) = t.rect.center();
                if let Some(c) = uia::element_at(x, y).filter(|c| c.role == "group" && c.rect.w > 50 && c.rect.w < t.rect.w) {
                    let r = snap.mapping.to_image_rect(&c.rect.intersect(&t.rect));
                    app_notes.push(format!("Canvas now: X {} to {}, Y {} to {}. Plan the whole figure centred in it, with the parts lined up", r.x + 4, r.x + r.w - 4, r.y + 4, r.y + r.h - 4));
                }
            }
            if let Some(t) = target.as_ref() {
                if recipe_app.is_empty() {
                    recipe_app = t.exe.clone();
                }
                let budget = (self.cfg.agent.context_tokens as usize / 8).clamp(300, 1600);
                if let Some(m) = maps.entry(t.exe.clone()).or_insert_with(|| knowledge::AppMap::load(&t.exe).map(|m| m.summary(task, budget))) {
                    app_notes.push(m.clone());
                }
            }
            if self.cfg.learn.lessons {
                let app = target.as_ref().map(|t| t.exe.as_str()).unwrap_or("desktop");
                let (lines, ids) = learn::lessons_for(app, 700);
                if !lines.is_empty() {
                    app_notes.push(format!("Lessons learned on this PC (follow them unless the screen shows otherwise):\n{}", lines.join("\n")));
                    used_lessons.extend(ids);
                }
            }
            let table = elements::table(&snap.elements, &snap.mapping, self.cfg.vision.max_elements);
            let obs = Observation {
                app: target.as_ref().map(|t| t.exe.clone()).unwrap_or_else(|| "desktop".into()),
                title: target.as_ref().map(|t| elements::sanitize(&t.title, 80)).unwrap_or_default(),
                display: format!("{}, screenshot {}x{}.", observe::display_words(&windfall_win::capture::monitors(), snap.monitor.index), snap.mapping.image_w, snap.mapping.image_h),
                elements: table,
                // Always: history is text only, so without it the model is blind.
                image: Some(snap.image.clone()),
                unchanged: false,
                inspect: region.is_some(),
                window: target.as_ref().map(|t| format!("W{} ", windfall_win::winlist::number(t))).unwrap_or_default(),
                notice: {
                    let n: Vec<String> = focus::news(target.as_ref()).into_iter().chain(snap.uia_error.as_ref().map(|e| format!("element list unavailable ({e})"))).collect();
                    (!n.is_empty()).then(|| n.join("; "))
                },
                windows: elements::sanitize(&observe::other_windows(target.as_ref(), 8), 600),
            };
            let req = prompt::build_turn(&TurnInput {
                mode: self.mode,
                task,
                app_notes: &app_notes,
                memory: &memory,
                history: &history,
                last_results: &last_results,
                obs: &obs,
                history_turns: self.cfg.agent.history_turns,
                context_tokens: self.cfg.agent.context_tokens,
                max_output_tokens: self.cfg.agent.max_output_tokens,
                effort: &self.cfg.agent.effort,
            });
            self.remember(&snap);

            // ---- fast decision (Gemini Decision 2): one forward pass, ~150 ms.
            let choices = decision_choices(&snap.elements);
            let decider = self.decider.clone().filter(|_| self.mode.acts() && !choices.is_empty());
            let jpeg = Some(snap.image.jpeg.clone());
            if let Some(d) = decider.as_ref().filter(|d| d.mode == "on" && decided_streak < 6) {
                match d.decide(task, &obs.elements, jpeg.as_deref(), &choices) {
                    Ok(dec) => {
                        if let Some(id) = dec.confident_press(d.min_confidence) {
                            decided_streak += 1;
                            ui.event(Event::Status(format!("Decided in {} ms without the planner", dec.ms)));
                            let cmd = Command::PressElement { id };
                            let ctx = TurnCtx { mode: self.mode, map: &snap.mapping, elements: &snap.elements, target: target.as_ref() };
                            let r = self.run_command(&cmd, &ctx, ui, &mut log);
                            let named = knowledge::named_step(&cmd.to_string(), &snap.elements);
                            if r.starts_with("ok") {
                                if let Some((f, why)) = pending_fail.take() {
                                    fixes.extend(learn::failure_lesson(&obs.app, &f, &why, &named));
                                }
                                steps.push(named);
                            } else {
                                failures.push(format!("{named} -> {}", r.chars().take(120).collect::<String>()));
                                pending_fail = Some((named, r.clone()));
                                decided_streak = 6; // let the planner take over
                            }
                            history.push(PastTurn {
                                observation: prompt::past_observation(turn as usize, &obs, &last_results),
                                plan: format!("{cmd}  (fast decision, p={:.2})", dec.next_probability),
                                results: String::new(),
                            });
                            last_results = r;
                            observe::settle(snap.monitor.rect, self.cfg.vision.settle_ms);
                            continue;
                        }
                    }
                    Err(e) => ui.event(Event::Status(format!("fast decision unavailable: {}", e.to_string().chars().take(80).collect::<String>()))),
                }
            }
            decided_streak = 0;
            // Shadow mode only measures: once per task (it uses the same quota as
            // the planner) and on its own thread, which nothing waits for.
            let shadow = decider.filter(|d| d.mode == "shadow" && turn == 1).map(|d| {
                let (task, screen, choices) = (task.to_string(), obs.elements.clone(), choices.clone());
                let (tx, rx) = unbounded::<(Option<u32>, bool)>();
                std::thread::spawn(move || {
                    let dec = d.decide(&task, &screen, jpeg.as_deref(), &choices);
                    if let (Ok(dec), Ok((first, done))) = (dec, rx.recv()) {
                        windfall_llm::decision::log_shadow(&dec, first, done);
                    }
                });
                tx
            });

            // ---- plan (streamed on its own thread) and execute line by line
            ui.event(Event::Status("Thinking".into()));
            overlay::status(Some("Thinking"));
            let (tx, rx) = unbounded::<String>();
            let cancel = self.cancel.clone();
            // Set when the rest of the answer would be thrown away anyway.
            let enough = Arc::new(AtomicBool::new(false));
            let enough_seen = enough.clone();
            let mut planner = self.planner.take().expect("planner");
            let mut plan_text = String::new();
            let mut results: Vec<String> = Vec::new();
            let mut finished: Option<String> = None;
            let mut acted = 0usize;
            let mut this_turn: std::collections::HashSet<String> = Default::default();
            let mut cut_off = false;
            let mut unsure = false;
            let mut other_display = false;
            let mapping = snap.mapping;
            let els = snap.elements.clone();
            let (plan_result, planner_back) = std::thread::scope(|s| {
                let handle = s.spawn(move || {
                    let mut splitter = LineSplitter::new();
                    let r = planner.plan(&req, &mut |delta| {
                        for l in splitter.push(delta) {
                            if tx.send(l).is_err() {
                                return false;
                            }
                        }
                        !cancel.load(Ordering::SeqCst) && !hooks::stop_requested() && !enough_seen.load(Ordering::SeqCst)
                    });
                    if let Some(l) = splitter.finish() {
                        let _ = tx.send(l);
                    }
                    drop(tx);
                    (r, planner)
                });
                for raw in rx.iter() {
                    let Some(cmd) = parse_line(&raw) else { continue };
                    if finished.is_some() || cut_off {
                        enough.store(true, Ordering::SeqCst);
                        continue; // drain
                    }
                    if hooks::stop_requested() || hooks::takeover() {
                        self.cancel.store(true, Ordering::SeqCst);
                        cut_off = true;
                        continue;
                    }
                    plan_text.push_str(&raw);
                    plan_text.push('\n');
                    let ctx = TurnCtx { mode: self.mode, map: &mapping, elements: &els, target: target.as_ref() };
                    match &cmd {
                        // Nothing confirmed that the last action worked: look before saying so.
                        Command::Done { .. } if unsure => {
                            cut_off = true;
                            results.push("not done yet: look at the new screenshot first and check that the result is really there".into());
                        }
                        Command::Done { summary } => finished = Some(summary.clone()),
                        Command::Say { text } => {
                            ui.event(Event::Say(text.clone()));
                            results.push("ok say".into());
                        }
                        Command::Answer { text } => {
                            ui.event(Event::Answer(text.clone()));
                            results.push("ok answer".into());
                        }
                        Command::Note { text } => {
                            memory.push(elements::sanitize(text, 200));
                            if memory.len() > 12 {
                                memory.remove(0);
                            }
                        }
                        Command::Wait { ms } => {
                            let until = Instant::now() + Duration::from_millis(*ms as u64);
                            while Instant::now() < until {
                                if hooks::stop_requested() || hooks::takeover() || self.cancel.load(Ordering::SeqCst) {
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(50));
                            }
                        }
                        Command::Monitor { index } => {
                            // Later lines would still use this picture's coordinates: look first.
                            match observe::find_display(&windfall_win::capture::monitors(), *index) {
                                Ok(_) => {
                                    monitor = Some(*index);
                                    other_display = *index != snap.monitor.index;
                                    results.push(format!("ok monitor {index} (this is its screenshot)"));
                                    cut_off = other_display;
                                }
                                Err(e) => results.push(format!("fail monitor {index}: {e}")),
                            }
                        }
                        Command::Inspect { x, y, w, h } => {
                            inspect = Some(mapping.to_screen_rect(&Rect::new(*x, *y, *w, *h)));
                            results.push("ok inspect (zoomed image next turn)".into());
                        }
                        Command::Unknown { line, why } => results.push(format!("unknown {line}: {why}")),
                        c if c.is_guide() => results.push(result_line(&c.to_string(), &exec::draw(c, &ctx))),
                        c => {
                            if acted >= self.cfg.agent.max_lines_per_turn {
                                cut_off = true;
                                results.push(format!("skipped: at most {} actions per turn", self.cfg.agent.max_lines_per_turn));
                                continue;
                            }
                            // Count each command once per turn: `press tab` three times
                            // in one plan is a plan, not a loop.
                            let first_this_turn = this_turn.insert(c.to_string());
                            let n = repeats.entry((c.to_string(), snap.frame_hash)).or_insert(0);
                            if first_this_turn {
                                *n += 1;
                            }
                            if *n >= 3 {
                                cut_off = true;
                                results.push(format!("skipped {c}: same action on the same screen 3 times; try something else"));
                                continue;
                            }
                            if first_this_turn {
                                recent_actions.push_back((c.to_string(), snap.frame_hash));
                            }
                            if recent_actions.len() > 8 {
                                recent_actions.pop_front();
                            }
                            if first_this_turn && recent_actions.len() >= 4 {
                                let len = recent_actions.len();
                                let (a1, b1, a2, b2) = (
                                    &recent_actions[len - 4],
                                    &recent_actions[len - 3],
                                    &recent_actions[len - 2],
                                    &recent_actions[len - 1],
                                );
                                if a1 == a2 && b1 == b2 && a1 != b1 {
                                    cut_off = true;
                                    results.push(format!("skipped {c}: alternating loop detected ({} <-> {}); try a different approach", a1.0, b1.0));
                                    continue;
                                }
                            }
                            acted += 1;
                            overlay::status(Some(&format!("{}", c.verb())));
                            ui.event(Event::Status(format!("{c}")));
                            let r = self.run_command(c, &ctx, ui, &mut log);
                            // Keys and pointer actions only say "sent"; a pressed
                            // control or a set value was confirmed by the app.
                            unsure = matches!(c, Command::Drag { .. } | Command::Press { .. } | Command::Type { target: None, .. })
                                || r.contains("sent")
                                || (unsure && !matches!(c, Command::Open { .. }));
                            let failed = !r.starts_with("ok");
                            let named = match c {
                                // "W3" means nothing in a later session: keep the title.
                                Command::Switch { name } => windfall_win::winlist::find_window(name)
                                    .filter(|w| name.eq_ignore_ascii_case(&format!("W{}", windfall_win::winlist::number(w))))
                                    .map(|w| Command::Switch { name: elements::sanitize(&w.title, 80) }.to_string())
                                    .unwrap_or_else(|| c.to_string()),
                                _ => knowledge::named_step(&c.to_string(), &els),
                            };
                            if failed {
                                failures.push(format!("{named} -> {}", r.chars().take(120).collect::<String>()));
                                pending_fail = Some((named, r.clone()));
                            } else {
                                if let Some((f, why)) = pending_fail.take() {
                                    fixes.extend(learn::failure_lesson(&obs.app, &f, &why, &named));
                                }
                                steps.push(named);
                            }
                            let switched = !failed && matches!(c, Command::Switch { .. } | Command::Open { .. } | Command::Reveal { .. } | Command::Window { .. });
                            if switched {
                                // Follow the window to whichever display it is on.
                                monitor = None;
                                pending_fail = None;
                            }
                            results.push(r);
                            if switched {
                                cut_off = true;
                                results.push("(another window may be in front now: look before acting)".into());
                            }
                            // A failed action invalidates the rest of the plan.
                            if failed {
                                cut_off = true;
                                results.push("(rest of this turn skipped after a failure)".into());
                            }
                        }
                    }
                }
                handle.join().expect("planner thread")
            });
            if let Some(tx) = shadow {
                let first = plan_text.lines().find_map(|l| match parse_line(l) {
                    Some(Command::PressElement { id }) | Some(Command::Click { at: windfall_core::Target::Element(id), .. }) => Some(Some(id)),
                    Some(c) if c.acts() => Some(None),
                    _ => None,
                });
                let _ = tx.send((first.flatten(), finished.is_some()));
            }
            let mut planner_back = planner_back;
            if let Some(n) = planner_back.take_notice() {
                ui.event(Event::Status(n));
            }
            self.planner = Some(planner_back);
            input::release_all();
            match plan_result {
                Ok(u) => {
                    total_in += u.input_tokens;
                    total_out += u.output_tokens;
                    total_cached += u.cache_read_tokens;
                    log.usage(&u);
                    ui.event(Event::Usage { turn: u, total_in, total_out, cached: total_cached });
                }
                Err(e) => {
                    let msg = format!("{e:#}");
                    if !(hooks::stop_requested() || self.cancel.load(Ordering::SeqCst)) {
                        ui.event(Event::Error(format!("Model error: {msg}")));
                        break;
                    }
                }
            }
            if hooks::stop_requested() || self.cancel.load(Ordering::SeqCst) {
                ui.event(Event::Error("Stopped.".into()));
                break;
            }
            if hooks::takeover() {
                self.paused = Some(PausedTask {
                    task: task.to_string(),
                    history,
                    memory,
                    last_results,
                    recipe_app: recipe_app.clone(),
                    steps: steps.clone(),
                });
                ui.event(Event::Error("Paused: you used the mouse or keyboard. Type 'resume' to continue.".into()));
                break;
            }

            if let Some(summary) = finished {
                outcome.done = true;
                outcome.summary = if summary.is_empty() { "Done.".into() } else { summary };
                // The scripted demo model does not do the task it is given.
                let scripted = self.planner_name().is_some_and(|n| n.starts_with("fake"));
                if self.mode.acts() && self.mode != Mode::Guide && !scripted {
                    let _ = knowledge::save_recipe_timed(task, &recipe_app, &steps, started.elapsed().as_secs_f32());
                    // One plain command answered it: learn to do that without asking.
                    let cmds: Vec<Command> = steps.iter().filter_map(|s| parse_line(s)).filter(|c| !matches!(c, Command::Wait { .. })).collect();
                    if failures.is_empty() && self.cfg.learn.replay {
                        if let Some(i) = intent::learn(task, &cmds) {
                            ui.event(Event::Status(format!("Learned this wording ({}); no model needed next time", i.replace('_', " "))));
                        }
                    }
                }
                ui.event(Event::Done(outcome.summary.clone()));
                break;
            }
            if plan_text.trim().is_empty() {
                empty_turns += 1;
                results.push("You wrote no commands. Reply with command lines only.".into());
                if empty_turns >= 2 {
                    ui.event(Event::Error("The model is not answering with commands.".into()));
                    break;
                }
            }
            // Only count valid non-empty actionable/answer lines toward stopping Guide mode.
            let has_guide_draw = plan_text.lines().filter_map(parse_line).any(|c| c.is_guide() || matches!(c, Command::Say { .. } | Command::Answer { .. }));
            if self.mode == Mode::Guide && acted == 0 && has_guide_draw && inspect.is_none() && !other_display {
                outcome.done = true;
                ui.event(Event::Done("Shown.".into()));
                break;
            }
            if turn == self.cfg.agent.max_turns && !outcome.done {
                ui.event(Event::Error(format!("Turn limit reached ({} turns) without finishing.", self.cfg.agent.max_turns)));
            }
            history.push(PastTurn {
                observation: prompt::past_observation(turn as usize, &obs, &last_results),
                plan: plan_text.trim_end().to_string(),
                results: String::new(),
            });
            last_results = results.join("\n");
            if acted > 0 {
                ui.event(Event::Status("Waiting for the screen".into()));
                observe::settle(snap.monitor.rect, self.cfg.vision.settle_ms);
            }
        }
        overlay::status(None);
        input::release_all();
        hooks::set_watch(false);
        let stopped = hooks::stop_requested() || self.cancel.load(Ordering::SeqCst) || hooks::takeover();
        let timed_out = started.elapsed().as_secs() > self.cfg.agent.max_seconds;
        // Learn from this run: only penalize lessons on actual task failures (not stop/takeover/timeout).
        let used: Vec<u64> = used_lessons.into_iter().collect();
        if outcome.done || (!stopped && !timed_out) {
            learn::record(&used, outcome.done);
        }
        let app = if recipe_app.is_empty() { "desktop".to_string() } else { recipe_app.clone() };
        if outcome.done && self.mode.acts() {
            for f in &fixes {
                if learn::safe_reflection(f) {
                    let _ = learn::add_lesson(f, &app, "self");
                }
            }
        }
        if self.cfg.learn.reflect && self.mode.acts() && !stopped && !timed_out && (!failures.is_empty() || outcome.turns >= 4) {
            ui.event(Event::Status("Learning from this run".into()));
            let added = self.reflect(task, &app, outcome.done, &steps, &failures);
            if added > 0 {
                ui.event(Event::Status(format!("Learned {added} lesson{} for next time", if added > 1 { "s" } else { "" })));
            }
        }
        outcome.input_tokens = total_in;
        outcome.output_tokens = total_out;
        log.note(&format!("end done={} turns={} in={} out={} cached={}", outcome.done, outcome.turns, total_in, total_out, total_cached));
        outcome
    }
}

/// A result line for people: `ok open "x" (opened X)` → "Opened X".
fn in_words(r: &str) -> String {
    let body = match r.strip_prefix("ok ") {
        // The note is the last bracket group; without one, the command itself.
        Some(rest) => match rest.find(" (").filter(|_| rest.ends_with(')')) {
            Some(i) => rest[i + 2..rest.len() - 1].to_string(),
            None => rest.to_string(),
        },
        None => match r.strip_prefix("fail ").and_then(|f| f.split_once(": ")) {
            Some((_, why)) => why.to_string(),
            None => r.to_string(),
        },
    };
    let mut c = body.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

#[cfg(test)]
mod words_tests {
    use super::{built_in, in_words};

    #[test]
    fn results_read_like_sentences() {
        assert_eq!(in_words("ok open \"calc\" (opened Calculator: window \"Calculator\" is showing)"), "Opened Calculator: window \"Calculator\" is showing");
        assert_eq!(in_words("ok press ctrl+t"), "Press ctrl+t");
        assert_eq!(in_words("fail open \"zz\": could not find an app"), "Could not find an app");
    }

    #[test]
    fn plain_lines_need_no_look_but_coordinates_do() {
        assert!(built_in("open notepad please").is_some() && built_in("scroll down").is_some());
        assert!(built_in("scroll 100 200 down 3").is_none() && built_in("type #3 \"x\"").is_none() && built_in("click 5 5").is_none());
    }
}

fn sanitize_note(s: &str) -> String {
    elements::sanitize(s, 300)
}

/// `lesson "text"` → text.
fn parse_lesson_line(l: &str) -> Option<String> {
    let l = l.trim().trim_start_matches(['-', '*', ' ']);
    let rest = l.strip_prefix("lesson").or_else(|| l.strip_prefix("Lesson"))?.trim().trim_start_matches(':').trim();
    let t = rest.trim_matches('"').trim();
    (!t.is_empty()).then(|| t.to_string())
}

#[cfg(test)]
mod learn_tests {
    use windfall_core::Element;

    #[test]
    fn names_as_models_write_them() {
        let el = |id, role: &str, name: &str| Element { id, role: role.into(), name: name.into(), enabled: true, ..Default::default() };
        let els = vec![el(1, "btn", "Don’t save"), el(2, "tab", "Springfield, Illinois Weather"), el(3, "btn", "Save"), el(4, "link", "Home"), el(5, "tab", "Home")];
        assert_eq!(super::find_to_act(&els, "btn", "Don't Save"), Some(1));
        assert_eq!(super::find_to_act(&els, "tab", "Springfield, Ill…"), Some(2));
        assert_eq!(super::find_to_act(&els, "item", "springfield, illinois weather"), Some(2), "a tab called an item");
        assert_eq!(super::find_to_act(&els, "btn", "Home"), None, "two of them: do not guess");
        assert_eq!(super::find_named(&els, "dlg", "Save"), None, "checks stay strict");
    }

    #[test]
    fn lesson_lines() {
        assert_eq!(super::parse_lesson_line("lesson \"Use the View tab\"").as_deref(), Some("Use the View tab"));
        assert_eq!(super::parse_lesson_line("- Lesson: sort from the header"), Some("sort from the header".into()));
        assert_eq!(super::parse_lesson_line("none"), None);
    }
}

/// Controls Gemini Decision may pick: pressable, named, not password fields.
pub fn decision_choices(els: &[Element]) -> Vec<windfall_llm::decision::Choice> {
    els.iter()
        .filter(|e| e.enabled && !e.password && !e.name.trim().is_empty())
        .filter(|e| matches!(e.role.as_str(), "btn" | "mi" | "tab" | "item" | "link" | "chk" | "radio" | "node" | "combo" | "row" | "col"))
        .take(80)
        .map(|e| windfall_llm::decision::Choice { id: e.id, label: format!("{} \"{}\"", e.role, elements::sanitize(&e.name, 60)) })
        .collect()
}

/// Does the line target a control by name (`press [btn "Save"]`)?
fn names_target(line: &str) -> bool {
    line.split_whitespace().nth(1).is_some_and(|w| w.starts_with('[')) && line.contains("\"]")
}

/// The control a client names: exact name first, then ignoring case, then a
/// prefix, then a part. `*` matches any role. Password fields are never bound.
fn find_named(els: &[Element], role: &str, name: &str) -> Option<u32> {
    let want = plain(name);
    // A name cut short in a list ("Springfield, Ill…") means "starts with".
    let want = want.trim_end_matches(['…', '.']).trim_end().to_string();
    if want.is_empty() {
        return None;
    }
    let pool: Vec<&Element> = els.iter().filter(|e| !e.password && (role == "*" || e.role == role)).collect();
    let pick = |f: &dyn Fn(&str) -> bool| pool.iter().filter(|e| f(plain(&e.name).trim_end_matches('.'))).min_by_key(|e| !e.enabled).map(|e| e.id);
    pick(&|n| n == want)
        .or_else(|| pick(&|n| n.starts_with(&want)))
        .or_else(|| pick(&|n| n.contains(&want)))
}

/// For acting: like `find_named`, but when nothing of that kind has the name,
/// the only control of another kind with exactly that name will do (models
/// call a tab an item, a button a link).
fn find_to_act(els: &[Element], role: &str, name: &str) -> Option<u32> {
    find_named(els, role, name).or_else(|| {
        let want = plain(name);
        let mut hits = els.iter().filter(|e| !e.password && e.enabled && !matches!(e.role.as_str(), "text" | "img" | "pane" | "group" | "doc") && plain(&e.name) == want);
        let first = hits.next()?;
        hits.next().is_none().then_some(first.id)
    })
}

/// A name for comparing: lower case, straight quotes, single spaces. Apps
/// write "Don’t save"; models write "Don't Save".
fn plain(s: &str) -> String {
    let s: String = s.chars().map(|c| match c {
        '\u{2018}' | '\u{2019}' => '\'',
        '\u{201c}' | '\u{201d}' => '"',
        '\u{a0}' => ' ',
        c => c,
    }).collect();
    s.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The single pressable control with exactly this name (ignoring case).
fn only_named(els: &[Element], name: &str) -> Option<u32> {
    let want = name.trim().to_lowercase();
    let mut hits = els.iter().filter(|e| {
        !e.password && e.enabled && matches!(e.role.as_str(), "btn" | "link" | "tab" | "mi" | "chk" | "radio" | "item") && e.name.trim().to_lowercase() == want
    });
    let first = hits.next()?;
    hits.next().is_none().then_some(first.id)
}

/// A batch line that needs no look at the screen: a plain phrase ("scroll
/// down", "mute") or a command without coordinates or elements.
fn built_in(line: &str) -> Option<Vec<Command>> {
    let cmds = windfall_core::instant::plain_or_line(line, (640, 360))?;
    // A command line with coordinates or elements refers to the last look.
    let needs_look = matches!(parse_line(line), Some(Command::Scroll { .. } | Command::Type { .. }));
    let ok = |c: &Command| {
        matches!(c, Command::Window { .. } | Command::Switch { .. } | Command::Volume { .. } | Command::Open { .. } | Command::Press { .. } | Command::Scroll { .. } | Command::Type { target: None, .. })
    };
    (!needs_look && cmds.iter().all(ok)).then_some(cmds)
}

/// Compact semantic diff of UIA elements between two observations.
fn elements_delta(prev: &[Element], curr: &[Element], map: &Mapping, max: usize) -> String {
    let mut prev_used = vec![false; prev.len()];
    let mut lines: Vec<String> = Vec::new();
    for c in curr {
        let r = map.to_image_rect(&c.rect);
        let (cx, cy) = r.center();
        if r.is_empty() || cx < 0 || cy < 0 || cx >= map.image_w as i32 || cy >= map.image_h as i32 {
            continue;
        }
        let cname_raw = c.name.trim();
        let match_idx = prev
            .iter()
            .enumerate()
            .position(|(i, p)| !prev_used[i] && p.role == c.role && p.name.trim() == cname_raw);
        let cname = elements::sanitize(&c.name, 45);
        match match_idx {
            Some(i) => {
                prev_used[i] = true;
                let p = &prev[i];
                let pr = map.to_image_rect(&p.rect);
                let moved = (cx - pr.center().0).abs() > 24 || (cy - pr.center().1).abs() > 24;
                let val_chg = p.value != c.value;
                let state_chg = p.enabled != c.enabled || p.focused != c.focused || p.is_open() != c.is_open();
                if moved || val_chg || state_chg {
                    let mut s = format!("~ #{} {} \"{}\"", c.id, c.role, cname);
                    let sensitive = c.password || windfall_core::safety::is_sensitive_field(&c.name);
                    if val_chg && !sensitive {
                        if let Some(v) = c.value.as_deref() {
                            s.push_str(&format!(" ={:?}", elements::sanitize(v, 30)));
                        }
                    }
                    s.push_str(&format!(" {cx},{cy}"));
                    s.push_str(c.open_word());
                    if !c.enabled {
                        s.push_str(" off");
                    }
                    if c.focused {
                        s.push_str(" *");
                    }
                    lines.push(s);
                }
            }
            None => lines.push(format!("+ #{} {} \"{}\" {cx},{cy}{}", c.id, c.role, cname, c.open_word())),
        }
    }
    for (i, p) in prev.iter().enumerate() {
        if prev_used[i] {
            continue;
        }
        let pr = map.to_image_rect(&p.rect);
        let (px, py) = pr.center();
        if pr.is_empty() || px < 0 || py < 0 || px >= map.image_w as i32 || py >= map.image_h as i32 {
            continue;
        }
        lines.push(format!("- {} \"{}\"", p.role, elements::sanitize(&p.name, 45)));
    }
    if lines.len() > max {
        let extra = lines.len() - max;
        lines.truncate(max);
        lines.push(format!("… {extra} more changes"));
    }
    if lines.is_empty() { String::new() } else { lines.join("\n") + "\n" }
}

fn interior_contains(r: Rect, x: i32, y: i32, margin: i32) -> bool {
    r.w > margin * 2
        && r.h > margin * 2
        && x >= r.x + margin
        && x < r.x + r.w - margin
        && y >= r.y + margin
        && y < r.y + r.h - margin
}

#[cfg(test)]
mod batch_tests {
    use super::*;

    #[test]
    fn interior_contains_respects_margin() {
        let r = Rect::new(100, 100, 300, 200);
        assert!(interior_contains(r, 116, 116, 16));
        assert!(interior_contains(r, 383, 283, 16));
        assert!(!interior_contains(r, 115, 116, 16));
        assert!(!interior_contains(r, 384, 283, 16));
        assert!(!interior_contains(Rect::new(0, 0, 20, 20), 10, 10, 16));
    }

    fn el(id: u32, role: &str, name: &str) -> Element {
        Element { id, role: role.into(), name: name.into(), enabled: true, ..Default::default() }
    }

    #[test]
    fn named_targets_bind_loosely_but_never_to_passwords() {
        let mut pw = el(4, "edit", "Password");
        pw.password = true;
        let els = vec![el(1, "btn", "Save as…"), el(2, "mi", "Rename"), el(3, "edit", "File name"), pw];
        assert_eq!(find_named(&els, "btn", "Save as…"), Some(1));
        assert_eq!(find_named(&els, "btn", "save"), Some(1));
        assert_eq!(find_named(&els, "*", "rename"), Some(2));
        assert_eq!(find_named(&els, "btn", "Rename"), None);
        assert_eq!(find_named(&els, "*", "Password"), None);
        assert!(names_target("press [btn \"Save\"]") && names_target("type [edit \"Name\"] \"x\""));
        assert!(!names_target("type \"see [btn \\\"x\\\"]\"") && !names_target("press #3"));
    }

    #[test]
    fn elements_delta_reports_added_removed_and_changed() {
        let map = Mapping::fit(Rect::new(0, 0, 1000, 500), 1000);
        let mk = |id, role: &str, name: &str, val: Option<&str>| Element {
            id, role: role.into(), name: name.into(), rect: Rect::new(10, 10, 80, 30), enabled: true,
            value: val.map(Into::into), ..Default::default()
        };
        let prev = vec![mk(1, "btn", "Cancel", None), mk(2, "edit", "Name", Some("old"))];
        let curr = vec![mk(1, "edit", "Name", Some("new")), mk(2, "btn", "Save", None)];
        let d = elements_delta(&prev, &curr, &map, 20);
        assert!(d.contains("~ #1 edit \"Name\" =\"new\""));
        assert!(d.contains("+ #2 btn \"Save\""));
        assert!(d.contains("- btn \"Cancel\""));
    }

    #[test]
    fn elements_delta_skips_offscreen_prev_elements() {
        let map = Mapping::fit(Rect::new(-1920, 0, 1280, 720), 1280);
        let prev = vec![Element {
            id: 1, role: "btn".into(), name: "OnDisplay1".into(), rect: Rect::new(100, 40, 80, 30), enabled: true, ..Default::default()
        }];
        let d = elements_delta(&prev, &[], &map, 20);
        assert!(d.is_empty());
    }
}
