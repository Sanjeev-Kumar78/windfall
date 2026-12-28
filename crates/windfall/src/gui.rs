//! The Windfall panel: a small always-on-top window with the task box,
//! the live transcript, Stop, mode, and settings; a tray icon; global hotkeys.
//! The agent runs on its own thread; the UI never blocks on it.

use anyhow::{anyhow, Result};
use crossbeam_channel::{bounded, unbounded, Receiver, Sender};
use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use windfall_agent::{Agent, Event, Ui};
use windfall_core::{Config, Mode};

const TITLE: &str = "Windfall";

mod settings;

// Palette: warm neutral greys like an instrument panel, one amber accent for
// what you can act on; green/orange/red only for state. No gradients, no glow.
const BG: egui::Color32 = egui::Color32::from_rgb(17, 17, 16);
const PANEL: egui::Color32 = egui::Color32::from_rgb(22, 22, 21);
const CARD: egui::Color32 = egui::Color32::from_rgb(28, 28, 27);
const CARD_HI: egui::Color32 = egui::Color32::from_rgb(38, 38, 36);
const BORDER: egui::Color32 = egui::Color32::from_rgb(48, 47, 44);
const ACCENT: egui::Color32 = egui::Color32::from_rgb(222, 168, 82);
const TEXT: egui::Color32 = egui::Color32::from_rgb(234, 231, 224);
const MUTED: egui::Color32 = egui::Color32::from_rgb(146, 142, 134);
const OK: egui::Color32 = egui::Color32::from_rgb(120, 190, 140);
const WARN: egui::Color32 = egui::Color32::from_rgb(226, 132, 80);
const ERR: egui::Color32 = egui::Color32::from_rgb(226, 88, 78);

fn theme(ctx: &egui::Context) {
    use egui::{FontId, Stroke, TextStyle};
    let mut v = egui::Visuals::dark();
    v.panel_fill = BG;
    v.window_fill = CARD;
    v.faint_bg_color = PANEL;
    v.extreme_bg_color = PANEL;
    v.window_corner_radius = 8.into();
    v.menu_corner_radius = 6.into();
    v.window_shadow = egui::Shadow { offset: [0, 6], blur: 18, spread: 0, color: egui::Color32::from_black_alpha(110) };
    v.popup_shadow = egui::Shadow { offset: [0, 4], blur: 12, spread: 0, color: egui::Color32::from_black_alpha(100) };
    v.window_stroke = Stroke::new(1.0_f32, BORDER);
    v.selection.bg_fill = ACCENT.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    v.hyperlink_color = ACCENT;
    v.override_text_color = Some(TEXT);
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = 6.into();
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    v.widgets.inactive.weak_bg_fill = CARD;
    v.widgets.inactive.bg_fill = CARD;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
    v.widgets.hovered.weak_bg_fill = CARD_HI;
    v.widgets.hovered.bg_fill = CARD_HI;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT.gamma_multiply(0.8));
    v.widgets.active.weak_bg_fill = CARD_HI;
    v.widgets.active.bg_fill = ACCENT;
    v.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, TEXT);
    ctx.set_visuals(v);
    ctx.style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(12.0, 6.0);
        s.spacing.interact_size.y = 30.0;
        s.text_styles.insert(TextStyle::Body, FontId::proportional(14.0));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(14.0));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(12.0));
        s.text_styles.insert(TextStyle::Heading, FontId::proportional(19.0));
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(13.0));
    });
}

/// "gemini:gemini-4-hydrogen (+2 fallbacks)" → "gemini-4-hydrogen · 2 fallbacks".
fn short_model(name: &str) -> String {
    let (model, rest) = name.split_once(" (+").unwrap_or((name, ""));
    let model = model.split_once(':').map(|(_, m)| m).unwrap_or(model);
    match rest.trim_end_matches(')') {
        "" => model.to_string(),
        r => format!("{model} · {r}"),
    }
}

fn card(fill: egui::Color32) -> egui::Frame {
    egui::Frame::default().fill(fill).stroke(egui::Stroke::new(1.0_f32, BORDER)).corner_radius(6).inner_margin(egui::Margin::symmetric(11, 8))
}

/// The end of a task: a coloured rule, a label and the summary.
fn status_line(ui: &mut egui::Ui, width: f32, color: egui::Color32, label: &str, text: &str) {
    egui::Frame::default().inner_margin(egui::Margin { left: 10, right: 6, top: 4, bottom: 4 }).show(ui, |ui| {
        ui.set_max_width(width * 0.95);
        let top = ui.cursor().top();
        ui.label(egui::RichText::new(label).size(11.5).strong().color(color));
        ui.label(egui::RichText::new(text).color(TEXT));
        let r = ui.min_rect();
        ui.painter().line_segment([egui::pos2(r.left() - 8.0, top), egui::pos2(r.left() - 8.0, r.bottom())], egui::Stroke::new(2.0_f32, color));
    });
}

/// A small status tag: coloured text, no capsule.
fn pill(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    ui.label(egui::RichText::new(text).size(11.5).color(color));
}

enum Job {
    Task(String),
    SetMode(Mode),
    SetConfig(Box<Config>),
}

enum Msg {
    Event(Event),
    Confirm { what: String, deadline: Instant, reply: Sender<bool> },
    Busy(bool),
    Planner(Result<String, String>),
    Transcript(Result<String, String>),
    Hotkey(usize),
    Learned(Result<String, String>),
    /// What Learn app is reading right now.
    Learning(String),
    Live(crate::live::LiveEvent),
    Models(String, Result<Vec<String>, String>),
}

struct GuiUi {
    tx: Sender<Msg>,
    ctx: egui::Context,
}

impl GuiUi {
    fn send(&self, m: Msg) {
        let _ = self.tx.send(m);
        self.ctx.request_repaint();
    }
}

impl Ui for GuiUi {
    fn event(&self, e: Event) {
        self.send(Msg::Event(e));
    }
    fn confirm(&self, what: &str, timeout: Duration) -> bool {
        let (rtx, rrx) = bounded(1);
        let deadline = Instant::now() + timeout;
        self.send(Msg::Confirm { what: what.to_string(), deadline, reply: rtx });
        windfall_win::winlist::focus_own(TITLE);
        while Instant::now() < deadline {
            if windfall_win::hooks::stop_requested() {
                return false;
            }
            match rrx.recv_timeout(Duration::from_millis(150)) {
                Ok(b) => return b,
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => return false,
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            }
        }
        false
    }
}

fn worker(cfg: Config, cancel_out: Sender<Arc<AtomicBool>>, jobs: Receiver<Job>, ui: GuiUi) {
    let mut agent = Agent::new(cfg.clone(), cfg.mode, None);
    let _ = cancel_out.send(agent.cancel.clone());
    let load = |agent: &mut Agent, ui: &GuiUi| {
        let cfg = agent.cfg.clone();
        match windfall_llm::make_planner(&cfg.provider, &cfg, &crate::key_lookup) {
            Ok(p) => {
                agent.set_planner(Some(p));
                agent.set_decider(windfall_llm::decision::make(&cfg, &crate::key_lookup));
                agent.warm_planner();
                ui.send(Msg::Planner(Ok(agent.planner_name().unwrap_or_default())));
            }
            Err(e) => {
                agent.set_planner(None);
                ui.send(Msg::Planner(Err(e.to_string())));
            }
        }
    };
    load(&mut agent, &ui);
    windfall_win::launch::prefetch();
    for job in jobs {
        match job {
            Job::SetMode(m) => agent.mode = m,
            Job::SetConfig(c) => {
                let mode = agent.mode;
                agent = Agent::new(*c, mode, None);
                let _ = cancel_out.send(agent.cancel.clone());
                load(&mut agent, &ui);
            }
            Job::Task(t) => {
                // Built-in commands work without any model set up.
                if agent.planner_name().is_none() && windfall_core::instant::match_instant(&t, (0, 0)).is_none() {
                    load(&mut agent, &ui);
                }
                ui.send(Msg::Busy(true));
                windfall_win::hooks::reset();
                agent.cancel.store(false, Ordering::SeqCst);
                if agent.mode.acts() {
                    windfall_win::overlay::status(Some(&format!("Working in {} mode · Esc twice to stop", agent.mode.label())));
                }
                let o = agent.run_task(&t, &ui);
                windfall_win::overlay::status(None);
                // `Event::Say` is already spoken by the GUI; only speak completion summaries when non-empty.
                if agent.cfg.agent.speak_replies && o.done && !o.summary.is_empty() && o.turns == 0 {
                    windfall_win::speech::say(&o.summary);
                }
                ui.send(Msg::Busy(false));
            }
        }
    }
}

#[derive(Clone)]
enum Row {
    User(String),
    Line(String, String),
    Result(String),
    Say(String),
    Done(String),
    Error(String),
    Info(String),
    Note(String),
}

struct Pending {
    what: String,
    deadline: Instant,
    reply: Sender<bool>,
}

struct App {
    /// Frames drawn so far (counted to 3, for start-up timing).
    frames: u8,
    /// The combinations Windows gave us: show the panel, and voice.
    hotkeys: [Option<String>; 2],
    /// Windows' animation setting, read at start.
    anim: bool,
    cfg: Config,
    mode: Mode,
    input: String,
    rows: Vec<Row>,
    busy: bool,
    status: String,
    planner: Result<String, String>,
    tokens: (u64, u64, u64),
    jobs: Sender<Job>,
    rx: Receiver<Msg>,
    tx: Sender<Msg>,
    cancel_rx: Receiver<Arc<AtomicBool>>,
    cancel: Option<Arc<AtomicBool>>,
    confirm: Option<Pending>,
    settings: bool,
    sp: settings::Panel,
    /// An example task clicked in the empty state, put into the task box.
    pending_suggestion: Option<String>,
    _tray: Option<tray_icon::TrayIcon>,
    menu_ids: [tray_icon::menu::MenuId; 3],
    last_exclude: Instant,
    focus_input: bool,
    /// The last app window in front that is not Windfall: what "Learn app" explores.
    last_app: Option<windfall_win::WindowInfo>,
    learning: bool,
    /// Running Gemini Live session: its stop flag.
    live: Option<Arc<AtomicBool>>,
    #[cfg(feature = "voice")]
    rec: Option<crate::voice::Recorder>,
}

/// Windfall's mark: an amber W on a dark rounded square, drawn here so the
/// taskbar, the tray and the title bar match.
fn icon_rgba(n: usize) -> Vec<u8> {
    let mut rgba = vec![0u8; n * n * 4];
    let pts = [(0.20f32, 0.30f32), (0.35, 0.72), (0.50, 0.42), (0.65, 0.72), (0.80, 0.30)];
    let px = 1.0 / n as f32;
    for y in 0..n {
        for x in 0..n {
            let (u, v) = ((x as f32 + 0.5) * px, (y as f32 + 0.5) * px);
            // Distance to the rounded square, then to the W's strokes.
            let (qx, qy) = ((u - 0.5).abs() - 0.28, (v - 0.5).abs() - 0.28);
            let sq = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() - 0.20;
            let w = pts
                .windows(2)
                .map(|p| {
                    let ((ax, ay), (bx, by)) = (p[0], p[1]);
                    let (dx, dy) = (bx - ax, by - ay);
                    let t = (((u - ax) * dx + (v - ay) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
                    ((u - ax - t * dx).powi(2) + (v - ay - t * dy).powi(2)).sqrt()
                })
                .fold(f32::MAX, f32::min)
                - 0.055;
            let cover = |d: f32| (0.5 - d / px).clamp(0.0, 1.0);
            let (bg, ink) = (cover(sq), cover(w));
            let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * ink) as u8;
            let i = (y * n + x) * 4;
            rgba[i..i + 4].copy_from_slice(&[mix(28, ACCENT.r()), mix(28, ACCENT.g()), mix(27, ACCENT.b()), (bg * 255.0) as u8]);
        }
    }
    rgba
}

fn tray_icon_image() -> tray_icon::Icon {
    tray_icon::Icon::from_rgba(icon_rgba(32), 32, 32).expect("icon")
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>, cfg: Config) -> App {
        crate::timing("window and OpenGL ready");
        let ctx = cc.egui_ctx.clone();
        theme(&ctx);
        let (tx, rx) = unbounded();
        let (jobs, jobs_rx) = unbounded();
        let (cancel_tx, cancel_rx) = unbounded();
        {
            let ui = GuiUi { tx: tx.clone(), ctx: ctx.clone() };
            let cfg = cfg.clone();
            std::thread::Builder::new()
                .name("windfall-agent".into())
                .spawn(move || worker(cfg, cancel_tx, jobs_rx, ui))
                .expect("agent thread");
        }

        // Global hotkeys: ask, talk.
        let mut status = String::new();
        let hotkeys;
        {
            let tx = tx.clone();
            let ctx = ctx.clone();
            // The usual combination first, then spares: another app may own it.
            let with = |first: &str, spares: &[&str]| std::iter::once(first).chain(spares.iter().copied()).map(str::to_string).collect::<Vec<_>>();
            let got = windfall_win::hotkey::register(
                vec![with(&cfg.hotkeys.ask, &["ctrl+alt+w", "ctrl+shift+space", "ctrl+alt+j"]), with(&cfg.hotkeys.talk, &["ctrl+alt+b", "ctrl+alt+k"])],
                move |i| {
                    let _ = tx.send(Msg::Hotkey(i));
                    ctx.request_repaint();
                },
            );
            hotkeys = [got.first().cloned().flatten(), got.get(1).cloned().flatten()];
        }

        crate::timing("hotkeys registered");
        // Tray.
        use tray_icon::menu::{Menu, MenuItem};
        let show = MenuItem::new("Show Windfall", true, None);
        let stop = MenuItem::new("Stop", true, None);
        let quit = MenuItem::new("Quit", true, None);
        let menu = Menu::new();
        let _ = menu.append_items(&[&show, &stop, &quit]);
        let tray = tray_icon::TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Windfall · Esc twice stops")
            .with_icon(tray_icon_image())
            .build()
            .ok();

        crate::timing("tray icon added");
        windfall_win::overlay::start();
        crate::timing("overlay started");
        let live = cfg.mode.acts();
        if let Err(e) = windfall_win::hooks::Hooks::install() {
            status = format!("Esc-twice hook failed ({e}); live modes are off");
        }
        let mode = if live && !windfall_win::hooks::Hooks::installed() { Mode::DryRun } else { cfg.mode };

        crate::timing("hooks installed");
        App {
            frames: 0,
            hotkeys,
            anim: crate::gui3d::animations_enabled(),
            sp: settings::Panel::from_config(&cfg),
            pending_suggestion: None,
            mode,
            cfg,
            input: String::new(),
            rows: vec![Row::Info(
                "Type it, press Voice, or go Live to talk. Everyday commands like “open Spotify”, “scroll down” or “volume 40” run at once, without a model.".into(),
            )],
            busy: false,
            status,
            planner: Err("loading model…".into()),
            tokens: (0, 0, 0),
            jobs,
            rx,
            tx,
            cancel_rx,
            cancel: None,
            confirm: None,
            settings: false,
            _tray: tray,
            menu_ids: [show.id().clone(), stop.id().clone(), quit.id().clone()],
            last_exclude: Instant::now() - Duration::from_secs(10),
            focus_input: true,
            last_app: None,
            learning: false,
            live: None,
            #[cfg(feature = "voice")]
            rec: None,
        }
    }

    fn stop(&mut self) {
        windfall_win::hooks::request_stop();
        if let Some(p) = self.confirm.take() {
            let _ = p.reply.send(false);
        }
        if let Some(l) = self.live.take() {
            l.store(true, Ordering::SeqCst);
        }
        if let Some(c) = &self.cancel {
            c.store(true, Ordering::SeqCst);
        }
        let released = windfall_win::input::release_all();
        windfall_win::speech::stop();
        windfall_win::overlay::clear();
        self.push_row(Row::Note(if released.is_empty() { "stop requested".into() } else { format!("stopped; released {}", released.join(", ")) }));
    }

    fn push_row(&mut self, row: Row) {
        const MAX_ROWS: usize = 400;
        self.rows.push(row);
        if self.rows.len() > MAX_ROWS {
            let extra = self.rows.len() - MAX_ROWS;
            self.rows.drain(..extra);
        }
    }

    fn submit(&mut self) {
        let t = self.input.trim().to_string();
        if t.is_empty() {
            return;
        }
        if self.busy || self.learning || self.live.is_some() {
            // Keep the text and say why nothing happened.
            self.status = if self.live.is_some() { "End Live to send a typed task" } else { "Still working: press Stop, or wait, then send this" }.into();
            return;
        }
        self.input.clear();
        self.run_task(t);
    }

    fn run_task(&mut self, t: String) {
        self.busy = true;
        self.push_row(Row::User(t.clone()));
        let _ = self.jobs.send(Job::Task(t));
    }

    fn show(ctx: &egui::Context) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        windfall_win::winlist::focus_own(TITLE);
    }

    #[cfg(feature = "voice")]
    fn toggle_talk(&mut self, ctx: &egui::Context) {
        if self.busy || self.learning || self.live.is_some() {
            self.status = "finish or stop the active task before recording voice".into();
            return;
        }
        if let Some(rec) = self.rec.take() {
            self.status = "transcribing…".into();
            let tx = self.tx.clone();
            let cfg = self.cfg.clone();
            let ctx = ctx.clone();
            let wav = rec.finish();
            std::thread::spawn(move || {
                let r = wav.and_then(|wav| crate::voice::transcribe(&cfg, wav)).map_err(|e| e.to_string());
                let _ = tx.send(Msg::Transcript(r));
                ctx.request_repaint();
            });
        } else {
            match crate::voice::Recorder::start() {
                Ok(r) => {
                    self.rec = Some(r);
                    self.status = "Listening. Press Send voice when you are done".into();
                }
                Err(e) => self.status = format!("microphone: {e}"),
            }
        }
    }

    #[cfg(not(feature = "voice"))]
    fn toggle_talk(&mut self, _ctx: &egui::Context) {
        self.status = "this build has no voice support".into();
    }

    fn pump(&mut self, ctx: &egui::Context) {
        while let Ok(c) = self.cancel_rx.try_recv() {
            self.cancel = Some(c);
        }
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Event(e) => match e {
                    Event::Status(s) => self.status = s,
                    Event::Turn(n) => self.status = format!("turn {n}"),
                    Event::Line { line, verdict } => self.push_row(Row::Line(line, verdict)),
                    Event::Result { result, .. } => self.push_row(Row::Result(result)),
                    Event::Say(t) => {
                        if self.cfg.agent.speak_replies {
                            windfall_win::speech::say(&t);
                        }
                        self.push_row(Row::Say(t))
                    }
                    Event::Answer(t) => self.push_row(Row::Say(t.replace("\\n", "\n"))),
                    Event::Done(t) => {
                        // A built-in command is one step: its result line says it all.
                        if t.ends_with("no model") {
                            while matches!(self.rows.last(), Some(Row::Line(..) | Row::Result(_))) {
                                self.rows.pop();
                            }
                        }
                        self.push_row(Row::Done(t))
                    }
                    Event::Error(t) => self.push_row(Row::Error(t)),
                    Event::Usage { total_in, total_out, cached, .. } => self.tokens = (total_in, total_out, cached),
                },
                Msg::Confirm { what, deadline, reply } => {
                    self.confirm = Some(Pending { what, deadline, reply });
                    Self::show(ctx);
                }
                Msg::Busy(b) => {
                    self.busy = b;
                    if !b {
                        self.status.clear();
                        self.focus_input = true;
                    }
                }
                Msg::Planner(p) => self.planner = p,
                Msg::Transcript(Ok(t)) if t.trim().is_empty() => self.status = "I heard nothing; try again closer to the microphone".into(),
                Msg::Transcript(Ok(t)) => {
                    self.status.clear();
                    self.input = t;
                    self.submit();
                }
                Msg::Transcript(Err(e)) => self.status = format!("voice: {e}"),
                Msg::Hotkey(0) => {
                    Self::show(ctx);
                    self.focus_input = true;
                }
                Msg::Hotkey(_) => self.toggle_talk(ctx),
                Msg::Live(e) => {
                    use crate::live::LiveEvent;
                    match e {
                        LiveEvent::Status(t) => self.status = t,
                        // Transcriptions arrive in fragments: grow the current bubble.
                        LiveEvent::You(t) => match self.rows.last_mut() {
                            Some(Row::User(prev)) => prev.push_str(&t),
                            _ => self.rows.push(Row::User(t.trim_start().to_string())),
                        },
                        LiveEvent::Gemini(t) => match self.rows.last_mut() {
                            Some(Row::Say(prev)) => prev.push_str(&t),
                            _ => self.rows.push(Row::Say(t.trim_start().to_string())),
                        },
                        LiveEvent::Tool { name, result, error } => {
                            self.rows.push(Row::Line(name.trim_start_matches("windfall_").to_string(), "allow".into()));
                            self.rows.push(Row::Result(if error { result } else { format!("ok {result}") }));
                        }
                        LiveEvent::Error(t) => {
                            self.push_row(Row::Error(t));
                            // Do not clear `self.live` here: non-fatal errors keep streaming until `Ended`.
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        }
                        LiveEvent::Ended(t) => {
                            self.push_row(Row::Note(t));
                            self.live = None;
                            self.status.clear();
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        }
                    }
                }
                Msg::Models(v, r) => {
                    self.sp.loading.remove(&v);
                    // A chosen model the provider no longer lists keeps its name.
                    self.sp.models.insert(v, r);
                }
                Msg::Learning(s) => self.status = s,
                Msg::Learned(r) => {
                    self.learning = false;
                    self.status.clear();
                    self.rows.push(match r {
                        Ok(t) => Row::Done(t),
                        Err(e) => Row::Error(format!("Could not learn the app: {e}")),
                    });
                }
            }
        }
        while let Ok(ev) = tray_icon::menu::MenuEvent::receiver().try_recv() {
            if ev.id == self.menu_ids[0] {
                Self::show(ctx);
            } else if ev.id == self.menu_ids[1] {
                self.stop();
            } else if ev.id == self.menu_ids[2] {
                self.stop();
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        while let Ok(ev) = tray_icon::TrayIconEvent::receiver().try_recv() {
            use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
            if matches!(ev, TrayIconEvent::DoubleClick { .. } | TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. }) {
                Self::show(ctx);
            }
        }
        if let Some(w) = windfall_win::winlist::foreground()
            .filter(|w| !w.is_own() && !matches!(w.class.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"))
            .filter(|w| !windfall_win::winlist::is_floating(w))
        {
            self.last_app = Some(w);
        }
        // Keep our own window out of screenshots (new viewports appear lazily).
        if self.last_exclude.elapsed() > Duration::from_secs(2) {
            windfall_win::winlist::exclude_own_from_capture();
            self.last_exclude = Instant::now();
        }
    }

    fn toggle_live(&mut self, ctx: &egui::Context) {
        if let Some(stop) = self.live.take() {
            stop.store(true, Ordering::SeqCst);
            self.status = "ending Live…".into();
            return;
        }
        if crate::live::api_key().is_none() {
            self.rows.push(Row::Error("Gemini Live needs a key: get a free one at aistudio.google.com/apikey, then Settings ▸ model gemini:… ▸ Save key (GEMINI_API_KEY).".into()));
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.live = Some(stop.clone());
        let mode = if self.mode == Mode::Drive && !self.cfg.allow_drive { Mode::Background } else { self.mode };
        // WINDFALL_LIVE_SAY: also send this request as text (testing the panel's Live without speaking).
        let say = std::env::var("WINDFALL_LIVE_SAY").ok().filter(|s| !s.trim().is_empty());
        let opts = crate::live::LiveOpts { mode, model: self.cfg.live_model.clone(), say, ..Default::default() };
        self.rows.push(Row::Note(format!("Gemini Live started ({mode}). Talk normally; your screen is shared while it runs. Esc twice ends it.")));
        // The panel is always on top: out of the way while Gemini works, so it never
        // covers what Gemini sees and clicks. It comes back when Live ends.
        windfall_win::overlay::status(Some("Gemini Live · Esc twice ends"));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        let (etx, erx) = unbounded::<crate::live::LiveEvent>();
        let tx = self.tx.clone();
        let ctx2 = ctx.clone();
        std::thread::spawn(move || {
            for e in erx {
                let _ = tx.send(Msg::Live(e));
                ctx2.request_repaint();
            }
        });
        let cfg = self.cfg.clone();
        std::thread::Builder::new()
            .name("windfall-live".into())
            .spawn(move || {
                let _ = crate::live::run(cfg, opts, etx, stop);
            })
            .expect("live thread");
    }

    fn learn(&mut self, ctx: &egui::Context) {
        if self.busy || self.learning || self.live.is_some() {
            return;
        }
        let Some(target) = self.last_app.clone() else {
            self.status = "click the app you want me to learn, then press Learn app".into();
            return;
        };
        if !windfall_win::winlist::alive(target.hwnd) {
            self.status = "that app window was closed; click an open app first".into();
            return;
        }
        windfall_win::hooks::reset();
        let deep = self.mode.acts();
        self.learning = true;
        let name = windfall_agent::knowledge::app_name(&target.title, &target.exe);
        self.status = format!("Learning {name}…");
        // Its result appears in the conversation, not behind Settings.
        self.settings = false;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _lock = match windfall_win::gui_lock::acquire(Duration::from_secs(30)) {
                Ok(l) => l,
                Err(e) => {
                    let _ = tx.send(Msg::Learned(Err(e.to_string())));
                    ctx.request_repaint();
                    return;
                }
            };
            if deep {
                windfall_win::winlist::activate(target.handle());
                std::thread::sleep(Duration::from_millis(300));
            }
            windfall_win::overlay::status(Some(&format!("Learning {name} · Esc twice to stop")));
            let step = |p: &str| {
                let _ = tx.send(Msg::Learning(format!("Learning {name}: {p}")));
                ctx.request_repaint();
            };
            let r = windfall_agent::knowledge::learn(&target, deep, &step).map(|(_, report)| {
                if deep { report } else { format!("{report} In Background mode it also opens the menus and tabs to learn what is inside.") }
            });
            windfall_win::overlay::status(None);
            let _ = tx.send(Msg::Learned(r.map_err(|e| e.to_string())));
            ctx.request_repaint();
        });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.frames < 3 {
            self.frames += 1;
            crate::timing("frame");
            if self.frames == 2 {
                windfall_win::overlay::status(None); // "starting…"
            }
        }
        self.pump(ctx);
        use crate::gui3d::{self, OrbState};
        let active = self.busy || self.learning || self.live.is_some();
        // The sphere turns only while something happens; idle, the panel just
        // wakes twice a second for the tray and the window in front.
        let turning = self.anim && active;
        ctx.request_repaint_after(Duration::from_millis(if turning { 33 } else { 500 }));
        let tm = if turning { ctx.input(|i| i.time) as f32 } else { 0.6 };
        let orb_state = if self.live.is_some() {
            OrbState::Live
        } else if self.busy || self.learning {
            OrbState::Busy
        } else if matches!(self.rows.last(), Some(Row::Error(_))) {
            OrbState::Error
        } else {
            OrbState::Idle
        };

        // Confirmation, with countdown.
        if let Some(p) = &self.confirm {
            let left = p.deadline.saturating_duration_since(Instant::now());
            let mut answer = None;
            egui::Window::new("Windfall needs your OK")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(&p.what);
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        if ui.button("Allow").clicked() {
                            answer = Some(true);
                        }
                        if ui.button("Deny").clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                            answer = Some(false);
                        }
                        ui.label(format!("auto-deny in {}s", left.as_secs()));
                    });
                });
            if left.is_zero() {
                answer = Some(false);
            }
            if let Some(a) = answer {
                let p = self.confirm.take().unwrap();
                let _ = p.reply.send(a);
            }
        }

        egui::TopBottomPanel::top("top")
            .frame(egui::Frame::default().fill(PANEL).inner_margin(egui::Margin { left: 14, right: 14, top: 10, bottom: 10 }).stroke(egui::Stroke::new(1.0_f32, BORDER)))
            .show_separator_line(false)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    // Status sphere: matte, lit from the top left; its bands turn while working.
                    let (r, _) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::hover());
                    gui3d::orb(ui.painter(), r.center(), 8.0, tm, orb_state, ACCENT, false);
                    ui.label(egui::RichText::new("Windfall").size(16.0).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(egui::Button::new(if self.settings { "Back" } else { "Settings" })).clicked() {
                            self.settings = !self.settings;
                            self.sp = settings::Panel::from_config(&self.cfg);
                        }
                        let on = self.live.is_some();
                        let live_btn = egui::Button::new(egui::RichText::new(if on { "End Live" } else { "Live" }).color(if on { egui::Color32::WHITE } else { TEXT }))
                            .fill(if on { ERR } else { CARD });
                        if ui
                            .add_enabled(!self.busy && !self.learning, live_btn)
                            .on_hover_text("Talk with Gemini Live: it hears you, sees your screen and acts through Windfall's safety gate.")
                            .clicked()
                        {
                            self.toggle_live(ctx);
                        }
                        // Say which app: the one used last, not this panel.
                        let app = self.last_app.as_ref().map(|w| windfall_agent::knowledge::app_name(&w.title, &w.exe)).filter(|n| n.chars().count() <= 14);
                        let learn = egui::Button::new(if self.learning { "Learning…".to_string() } else { format!("Learn {}", app.as_deref().unwrap_or("app")) });
                        let tip = match &self.last_app {
                            Some(w) => format!("Map the buttons, menus and settings of {} so tasks there start informed.", w.exe),
                            None => "Click an app first; Windfall maps its buttons, menus and settings.".into(),
                        };
                        if ui.add_enabled(!self.learning && !self.busy && self.live.is_none(), learn).on_hover_text(tip).clicked() {
                            self.learn(ctx);
                        }
                    });
                });
                ui.add_space(8.0);
                // The mode in words first, then the control that changes it.
                let (name, what, color) = match self.mode {
                    Mode::Background => ("Background", "does the task; your mouse stays yours", OK),
                    Mode::Drive => ("Drive", "does the task with your real mouse and keyboard", WARN),
                    Mode::Guide => ("Guide", "shows you where to click; does nothing itself", ACCENT),
                    Mode::DryRun => ("Preview", "only lists the steps; nothing happens", ACCENT),
                };
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new("Mode:").size(13.0).color(MUTED));
                    ui.label(egui::RichText::new(name).size(14.0).strong().color(color));
                    ui.label(egui::RichText::new(what).size(12.5).color(MUTED));
                });
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    let before = self.mode;
                    let mut modes = vec![(Mode::Background, "Background")];
                    if self.cfg.allow_drive {
                        modes.push((Mode::Drive, "Drive"));
                    }
                    modes.extend([(Mode::Guide, "Guide"), (Mode::DryRun, "Preview")]);
                    settings::segmented(ui, &mut self.mode, &modes);
                    if !self.cfg.allow_drive {
                        let b = egui::Button::new(egui::RichText::new("Drive is off").size(12.0).color(MUTED).underline()).frame(false);
                        if ui.add(b).on_hover_text("Drive uses your real mouse and keyboard. Turn it on in Settings, Behaviour").clicked() {
                            self.settings = true;
                            self.sp = settings::Panel::from_config(&self.cfg);
                            self.sp.tab = settings::Tab::Behaviour;
                        }
                    }
                    if self.mode != before {
                        if self.mode.acts() && !windfall_win::hooks::Hooks::installed() {
                            self.mode = before;
                            self.status = "live modes need the Esc-twice hook, which failed to install".into();
                        } else {
                            let _ = self.jobs.send(Job::SetMode(self.mode));
                        }
                    }
                });
                // The model in use, as a link to the picker.
                let (text, color, tip) = match &self.planner {
                    Ok(n) => (short_model(n), TEXT, format!("{n}. Click to change")),
                    Err(e) if e.starts_with("loading") => ("loading…".to_string(), MUTED, e.clone()),
                    Err(e) => ("choose one".to_string(), ACCENT, e.clone()),
                };
                ui.horizontal(|ui| {
                    ui.spacing_mut().interact_size.y = 20.0;
                    ui.label(egui::RichText::new("Model").size(12.0).color(MUTED));
                    let b = egui::Button::new(egui::RichText::new(text).size(12.0).color(color).underline()).frame(false);
                    if ui.add(b).on_hover_text(tip).clicked() {
                        self.settings = true;
                        self.sp = settings::Panel::from_config(&self.cfg);
                        self.sp.tab = settings::Tab::Model;
                    }
                });
                if self.settings {
                    return;
                }
                ui.add_space(4.0);
                // Built-in commands: the same path as typing them, so they show in
                // the list, obey the mode and never block the panel.
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().button_padding = egui::vec2(8.0, 3.0);
                    ui.spacing_mut().interact_size.y = 22.0;
                    let free = !self.busy && !self.learning && self.live.is_none();
                    for (label, task, tip) in [
                        ("Downloads", "open downloads", "Open the Downloads folder"),
                        ("Sound", "open ms-settings:sound", "Open sound settings"),
                        ("Snap left", "snap left", "Put the window in front on the left half"),
                        ("Snap right", "snap right", "Put the window in front on the right half"),
                    ] {
                        let b = egui::Button::new(egui::RichText::new(label).size(11.5).color(MUTED)).fill(CARD);
                        if ui.add_enabled(free, b).on_hover_text(tip).clicked() {
                            self.run_task(task.to_string());
                        }
                    }
                    let b = egui::Button::new(egui::RichText::new("Clear drawings").size(11.5).color(MUTED)).fill(CARD);
                    if ui.add(b).on_hover_text("Remove arrows and boxes from the screen").clicked() {
                        windfall_win::overlay::clear();
                    }
                });
            });

        egui::TopBottomPanel::bottom("bottom")
            .frame(egui::Frame::default().fill(PANEL).inner_margin(egui::Margin::symmetric(14, 10)).stroke(egui::Stroke::new(1.0_f32, BORDER)))
            .show_separator_line(false)
            .show(ctx, |ui| {
                if !self.status.is_empty() || self.busy {
                    ui.horizontal(|ui| {
                        if self.busy || self.learning {
                            ui.add(egui::Spinner::new().size(12.0).color(ACCENT));
                        }
                        ui.label(egui::RichText::new(&self.status).small().color(MUTED));
                    });
                }
                let mut enter = false;
                card(CARD).show(ui, |ui| {
                    let resp = ui.add(
                        egui::TextEdit::multiline(&mut self.input)
                            .frame(false)
                            .desired_rows(2)
                            .desired_width(f32::INFINITY)
                            // Enter sends; Shift+Enter starts a new line.
                            .return_key(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, egui::Key::Enter))
                            .hint_text("Type a task, e.g. open Spotify"),
                    );
                    if self.focus_input {
                        resp.request_focus();
                        self.focus_input = false;
                    }
                    enter = resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
                    ui.horizontal(|ui| {
                        #[cfg(feature = "voice")]
                        let recording = self.rec.is_some();
                        #[cfg(not(feature = "voice"))]
                        let recording = false;
                        let (label, color) = if recording { ("Send voice", ERR) } else { ("Voice", TEXT) };
                        let keys = self.hotkeys[1].as_ref().map(|k| format!(" ({k})")).unwrap_or_default();
                        let b = egui::Button::new(egui::RichText::new(label).size(12.5).color(color));
                        if ui.add_enabled(recording || !self.busy, b).on_hover_text(format!("Press, say a task, press again to send{keys}")).clicked() {
                            self.toggle_talk(ctx);
                        }
                        if matches!(self.rows.last(), Some(Row::Error(t)) if t.contains("'resume'")) && !self.busy {
                            if ui.small_button("Resume").clicked() {
                                self.input = "resume".into();
                                self.submit();
                            }
                        }
                        let (i, o, c) = self.tokens;
                        if i + o > 0 {
                            ui.label(egui::RichText::new(format!("{} in · {} cached · {} out", i, c, o)).small().color(MUTED));
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if self.busy {
                                let b = egui::Button::new(egui::RichText::new("Stop").color(egui::Color32::WHITE)).fill(ERR);
                                if ui.add(b).clicked() {
                                    self.stop();
                                }
                            } else {
                                let ready = !self.input.trim().is_empty();
                                let b = egui::Button::new(egui::RichText::new("Send").color(if ready { egui::Color32::BLACK } else { MUTED }))
                                    .fill(if ready { ACCENT } else { CARD_HI });
                                if ui.add(b).clicked() {
                                    self.submit();
                                }
                            }
                        });
                    });
                });
                if enter {
                    self.submit();
                }
                ui.add_space(2.0);
                let show = self.hotkeys[0].as_ref().map(|k| format!("{k} shows this panel · ")).unwrap_or_default();
                ui.label(egui::RichText::new(format!("{show}Esc twice stops")).size(11.5).color(MUTED.gamma_multiply(0.8)));
            });

        egui::CentralPanel::default().frame(egui::Frame::default().fill(BG).inner_margin(egui::Margin::symmetric(14, 8))).show(ctx, |ui| {
            if self.settings {
                self.settings_ui(ui);
                return;
            }
            let mut suggestion: Option<String> = None;
            egui::ScrollArea::vertical().stick_to_bottom(true).auto_shrink([false, false]).show(ui, |ui| {
                let width = ui.available_width();
                for r in &self.rows {
                    match r {
                        Row::User(t) => {
                            ui.add_space(8.0);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                                ui.set_max_width(width * 0.85);
                                card(CARD_HI).show(ui, |ui| {
                                    ui.label(egui::RichText::new(t).color(TEXT));
                                });
                            });
                        }
                        Row::Line(l, v) => {
                            let (dot, c) = match v.as_str() {
                                "allow" => ("›", MUTED),
                                v if v.starts_with("deny") => ("×", ERR),
                                _ => ("?", WARN),
                            };
                            ui.horizontal_wrapped(|ui| {
                                ui.label(egui::RichText::new(dot).color(c));
                                ui.label(egui::RichText::new(l).monospace().color(if v == "allow" { TEXT } else { c }));
                                if v != "allow" {
                                    pill(ui, v, c);
                                }
                            });
                        }
                        Row::Result(t) if t.starts_with("ok") => {
                            ui.label(egui::RichText::new(format!("    {}", t.trim_start_matches("ok "))).size(12.0).color(MUTED));
                        }
                        Row::Result(t) => {
                            ui.label(egui::RichText::new(format!("    {t}")).size(12.0).color(WARN));
                        }
                        Row::Say(t) => {
                            ui.add_space(4.0);
                            card(CARD).show(ui, |ui| {
                                ui.set_max_width(width * 0.9);
                                ui.label(t);
                            });
                        }
                        Row::Done(t) => {
                            ui.add_space(4.0);
                            status_line(ui, width, OK, "Done", t);
                        }
                        Row::Error(t) => {
                            ui.add_space(4.0);
                            status_line(ui, width, ERR, "Stopped", t);
                        }
                        Row::Note(t) => {
                            ui.label(egui::RichText::new(t).small().color(MUTED));
                        }
                        Row::Info(t) => {
                            // Empty state: plain words and three tasks to start from.
                            ui.add_space(18.0);
                            ui.label(egui::RichText::new("What should Windfall do?").size(18.0).strong());
                            ui.add_space(2.0);
                            ui.label(egui::RichText::new(t).size(12.5).color(MUTED));
                            ui.add_space(10.0);
                            for ex in ["Open Spotify", "Search YouTube for lofi music", "Open Downloads and sort by date modified"] {
                                if ui.add(egui::Button::new(egui::RichText::new(ex).size(13.0)).fill(CARD).min_size(egui::vec2(width, 30.0))).clicked() {
                                    suggestion = Some(ex.to_string());
                                }
                            }
                            ui.add_space(10.0);
                        }
                    }
                }
            });
            if suggestion.is_some() {
                self.pending_suggestion = suggestion;
            }
        });

        if let Some(s) = self.pending_suggestion.take() {
            self.input = s;
            self.focus_input = true;
        }
        // Esc twice anywhere stops (the hook); Esc in our window with no dialog also stops.
        if (self.busy || self.learning || self.live.is_some()) && self.confirm.is_none() && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.stop();
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stop();
        windfall_win::hooks::Hooks::shutdown();
    }
}

pub fn run(cfg: Config) -> Result<()> {
    // One panel: starting Windfall again shows the one that is running.
    let Some(_panel) = windfall_win::winlist::claim_panel() else {
        if !windfall_win::winlist::show_other_panel(TITLE, Duration::from_secs(12)) {
            return Err(anyhow!("Windfall is already running but its window did not come up; end windfall.exe in Task Manager and try again"));
        }
        return Ok(());
    };
    // Windows needs a second or more to set up graphics: say so at once.
    windfall_win::overlay::status(Some("starting…"));
    let level = |on: bool| if on { egui::WindowLevel::AlwaysOnTop } else { egui::WindowLevel::Normal };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(TITLE)
            .with_icon(egui::IconData { rgba: icon_rgba(64), width: 64, height: 64 })
            .with_inner_size([500.0, 720.0])
            .with_min_inner_size([420.0, 420.0])
            .with_window_level(level(cfg.panel_on_top)),
        ..Default::default()
    };
    eframe::run_native(TITLE, options, Box::new(move |cc| Ok(Box::new(App::new(cc, cfg)))))
        .map_err(|e| anyhow!("window: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_names_are_short() {
        assert_eq!(short_model("gemini:gemini-4-hydrogen (+2 fallbacks)"), "gemini-4-hydrogen · 2 fallbacks");
        assert_eq!(short_model("ollama:qwen3-vl:8b"), "qwen3-vl:8b");
    }

    #[test]
    fn icon_has_ink_and_clear_corners() {
        let i = icon_rgba(32);
        assert_eq!(i[3], 0, "corner is transparent");
        assert!(i.chunks(4).any(|p| p[0] == ACCENT.r() && p[3] == 255));
    }
}
