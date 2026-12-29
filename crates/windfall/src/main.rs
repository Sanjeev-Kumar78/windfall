//! Windfall — a Windows computer-use agent. Talk or type; it clicks.

mod connect;
mod doctor;
mod gui;
mod gui3d;
mod live;
mod mcp;
#[cfg(feature = "voice")]
mod voice;

use anyhow::{bail, Result};
use clap::{Parser, Subcommand};
use std::io::Write;
use std::time::Duration;
use windfall_agent::{Agent, Event, Ui};
use windfall_core::{Config, Mode};

#[derive(Parser)]
#[command(name = "windfall", version, about = "Talk or type, it clicks. A Windows computer-use agent.")]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Open the tray app (default).
    Gui,
    /// Run one task from the terminal. Dry-run unless --mode says otherwise.
    Run {
        task: String,
        #[arg(short, long, default_value = "dry-run")]
        mode: Mode,
        /// vendor:model, e.g. anthropic:claude-opus-5-5, ollama:qwen3-vl:8b, fake:demo
        #[arg(short, long)]
        provider: Option<String>,
        #[arg(long)]
        max_turns: Option<u32>,
    },
    /// Scripted offline demo (no key): plans opening Notepad, in dry-run.
    Demo {
        #[arg(short, long, default_value = "dry-run")]
        mode: Mode,
    },
    /// Print what the model would see; optionally save the screenshot.
    Observe {
        #[arg(long)]
        save: Option<std::path::PathBuf>,
        #[arg(long)]
        monitor: Option<u32>,
    },
    /// Run command lines directly (see docs/04-COMMANDS.md), through the safety gate.
    Act {
        lines: String,
        #[arg(short, long, default_value = "dry-run")]
        mode: Mode,
    },
    /// Serve MCP so the Claude app, Claude Code, ChatGPT/Codex or Cursor can drive Windows.
    Mcp {
        /// Serve over HTTP on this loopback address instead of stdio (needs WINDFALL_MCP_TOKEN).
        #[arg(long)]
        http: Option<String>,
        #[arg(short, long, default_value = "background")]
        mode: Mode,
    },
    /// Learn an app's layout (buttons, menus, settings) so later tasks start informed.
    /// Without --deep nothing is pressed; --deep also opens tabs and menu-bar menus.
    Explore {
        /// App, folder or file to open first, e.g. "Settings", "Paint", "notepad". Omit to explore the window in front after 3 s.
        app: Option<String>,
        #[arg(long)]
        deep: bool,
    },
    /// List what Windfall learned on this PC (lessons, wordings, recipes, app maps); --forget deletes it all.
    Learned {
        #[arg(long)]
        forget: bool,
        /// Delete one lesson by its number.
        #[arg(long)]
        forget_lesson: Option<u64>,
    },
    /// List the models a provider offers with your saved key, e.g. `windfall models gemini`.
    Models {
        #[arg(default_value = "gemini")]
        vendor: String,
    },
    /// Time each part of a planner turn. The model gets a drawn test picture, never your screen.
    Speed {
        /// vendor:model to time instead of the configured one.
        #[arg(short, long)]
        provider: Option<String>,
    },
    /// How well fast decisions (Gemini Decision 2) agreed with the planner, and how fast they were.
    DecideStats,
    /// List open windows and which one Windfall would act in (reads only; nothing is captured).
    Windows {
        /// Also show which window `switch NAME` would pick.
        #[arg(long)]
        find: Option<String>,
    },
    /// Teach Windfall a lesson it keeps for future sessions, e.g. "my invoices are in D:\\Invoices".
    Teach {
        text: String,
        /// Only for this app (exe name, e.g. excel.exe).
        #[arg(long)]
        app: Option<String>,
    },
    /// Print how to connect an AI app over MCP: claude-desktop, claude-code, codex, gemini-cli, antigravity, cursor, vscode, chatgpt.
    Connect {
        #[arg(default_value = "all")]
        client: String,
    },
    /// Pair with Gemini Live by voice: it hears you, watches the screen, and acts through Windfall.
    Live {
        /// Live model (default: live_model in config, gemini-4-live).
        #[arg(long)]
        model: Option<String>,
        #[arg(short, long, default_value = "background")]
        mode: Mode,
        /// Prebuilt voice name, e.g. Kore, Puck, Zephyr.
        #[arg(long)]
        voice: Option<String>,
        /// Speech language (BCP-47), e.g. en-US, hi-IN.
        #[arg(long)]
        language: Option<String>,
        /// Voice only: do not send screen frames.
        #[arg(long)]
        no_screen: bool,
        /// You wear headphones: keep the mic open while Gemini talks so you can interrupt.
        #[arg(long)]
        headphones: bool,
        /// Only check the connection: set up, get one short reply, disconnect (no mic, no speakers).
        #[arg(long)]
        check: bool,
        /// Send this request as text instead of speaking (no mic or speakers), then end after --seconds.
        #[arg(long)]
        say: Option<String>,
        #[arg(long, default_value_t = 40)]
        seconds: u64,
    },
    /// Ask Gemini Decision 2 about the screen in front once, and show its answer and latency.
    DecideCheck {
        /// The task to decide for.
        #[arg(default_value = "open the settings")]
        task: String,
    },
    /// Check the setup and explain what is missing.
    Doctor,
    /// Save or delete an API key in Windows Credential Manager.
    Key {
        #[arg(value_parser = ["set", "delete"])]
        action: String,
        /// e.g. ANTHROPIC_API_KEY, OPENAI_API_KEY, OPENROUTER_API_KEY
        name: String,
    },
    /// Show the config file path and contents.
    Config,
}

/// Terminal UI: prints events, confirms with a native dialog.
pub struct TermUi;

impl Ui for TermUi {
    fn event(&self, e: Event) {
        let mut out = std::io::stdout().lock();
        let _ = match e {
            Event::Turn(n) => writeln!(out, "── turn {n}"),
            Event::Line { line, verdict } if verdict != "allow" => writeln!(out, "  » {line}   [{verdict}]"),
            Event::Line { line, .. } => writeln!(out, "  » {line}"),
            Event::Result { result, .. } => writeln!(out, "    {result}"),
            Event::Say(t) => writeln!(out, "  💬 {t}"),
            Event::Answer(t) => writeln!(out, "  📝 {}", t.replace("\\n", "\n")),
            Event::Done(t) => writeln!(out, "✔ {t}"),
            Event::Error(t) => writeln!(out, "✖ {t}"),
            Event::Usage { turn, total_in, total_out, cached } => writeln!(
                out,
                "    tokens: +{} in / +{} out (cached {cached}) · total {total_in}/{total_out} · first token {} ms, turn {} ms",
                turn.input_tokens,
                turn.output_tokens,
                turn.first_token_ms.map(|m| m.to_string()).unwrap_or("-".into()),
                turn.total_ms
            ),
            Event::Status(_) => Ok(()),
        };
    }

    fn confirm(&self, what: &str, timeout: Duration) -> bool {
        println!("  ? confirm: {what}");
        windfall_win::dialog::confirm("Windfall needs your OK", what, timeout)
    }
}

pub fn key_lookup(name: &str) -> Option<String> {
    windfall_win::credentials::lookup(name)
}

pub fn make_agent(cfg: &Config, mode: Mode, provider: Option<&str>) -> Result<Agent> {
    let spec = provider.map(str::to_string).unwrap_or_else(|| cfg.provider.clone());
    let planner = windfall_llm::make_planner(&spec, cfg, &key_lookup)?;
    let mut agent = Agent::new(cfg.clone(), mode, Some(planner));
    if !spec.starts_with("fake") {
        agent.set_decider(windfall_llm::decision::make(cfg, &key_lookup));
    }
    Ok(agent)
}

/// `windfall speed`: where a planner turn's time goes.
fn speed(cfg: &Config, provider: Option<&str>) -> Result<()> {
    use windfall_core::prompt::{build_turn, Observation, TurnInput};
    use windfall_core::{Mapping, Rect};
    let t = std::time::Instant::now();
    match Agent::new(cfg.clone(), Mode::DryRun, None).observe_now(None) {
        Ok(_) => println!("read the screen (stays on this PC): {} ms", t.elapsed().as_millis()),
        Err(e) => println!("read the screen: {e}"),
    }
    // A plain grey picture with one light button.
    let rect = Rect::new(0, 0, 1280, 720);
    let mut rgba = vec![70u8; 1280 * 720 * 4];
    for y in 330..390 {
        for x in 560..720 {
            rgba[(y * 1280 + x) * 4..][..3].fill(230);
        }
    }
    let frame = windfall_win::capture::Frame { rect, rgba };
    let image = windfall_agent::observe::encode(&frame, &Mapping::fit(rect, 1280), cfg.vision.jpeg_quality)?;
    let obs = Observation {
        app: "test.exe".into(),
        title: "Test".into(),
        display: "Display 1 of 1, screenshot 1280x720.".into(),
        elements: "#1 btn \"Save\" 640,360\n".into(),
        image: Some(image),
        ..Default::default()
    };
    let req = build_turn(&TurnInput {
        mode: Mode::Background,
        task: "Press Save",
        app_notes: &[],
        memory: &[],
        history: &[],
        last_results: "",
        obs: &obs,
        history_turns: 0,
        context_tokens: cfg.agent.context_tokens,
        max_output_tokens: cfg.agent.max_output_tokens,
        effort: &cfg.agent.effort,
    });
    let mut planner = windfall_llm::make_planner(provider.unwrap_or(&cfg.provider), cfg, &key_lookup)?;
    println!("model: {}", planner.name());
    planner.warm();
    for i in 1..=3 {
        let mut text = String::new();
        let r = planner.plan(&req, &mut |d| {
            text.push_str(d);
            true
        });
        if let Some(n) = planner.take_notice() {
            println!("  {n}");
        }
        match r {
            Ok(u) => println!(
                "turn {i}: first words {} ms, finished {} ms, {} tokens in, {} out: {}",
                u.first_token_ms.unwrap_or(0),
                u.total_ms,
                u.input_tokens,
                u.output_tokens,
                text.trim().replace('\n', "; ")
            ),
            Err(e) => println!("turn {i}: {e:#}"),
        }
    }
    Ok(())
}

/// Live modes need the Esc-twice hooks.
pub fn prepare_live(mode: Mode) -> Result<()> {
    windfall_win::hooks::Hooks::install().or_else(|e| if mode.acts() { Err(e) } else { Ok(()) })?;
    if mode == Mode::Drive {
        println!("Drive mode: Windfall uses the real mouse and keyboard. Press Esc twice to stop; touching the mouse pauses it.");
    }
    Ok(())
}

fn hide_console_if_double_clicked() {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Console::{FreeConsole, GetConsoleProcessList};
        let mut list = [0u32; 4];
        if GetConsoleProcessList(&mut list) <= 1 {
            let _ = FreeConsole();
        }
    }
}

/// `WINDFALL_TIMING=1` prints how long each start-up step took.
pub fn timing(step: &str) {
    static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let t0 = T0.get_or_init(std::time::Instant::now);
    if std::env::var_os("WINDFALL_TIMING").is_some() {
        eprintln!("[{:>6} ms] {step}", t0.elapsed().as_millis());
    }
}

fn main() {
    timing("main");
    // Keep disk use flat: condense finished run logs from earlier sessions now,
    // and this session's when it closes (see windfall-agent::housekeeping).
    let cfg = Config::load().unwrap_or_default();
    windfall_agent::housekeeping::sweep(&cfg, false);
    timing("housekeeping done");
    let r = real_main();
    windfall_agent::housekeeping::sweep(&cfg, true);
    if let Err(e) = r {
        eprintln!("windfall: {e:#}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<()> {
    windfall_win::dpi::make_dpi_aware();
    let cli = Cli::parse();
    let mut cfg = Config::load()?;
    match cli.cmd.unwrap_or(Cmd::Gui) {
        Cmd::Gui => {
            hide_console_if_double_clicked();
            gui::run(cfg)
        }
        Cmd::Run { task, mode, provider, max_turns } => {
            if let Some(n) = max_turns {
                cfg.agent.max_turns = n;
            }
            prepare_live(mode)?;
            windfall_win::hooks::reset();
            let mut agent = make_agent(&cfg, mode, provider.as_deref())?;
            agent.warm_planner();
            windfall_win::launch::prefetch();
            println!("Windfall · {} · {} · Esc twice stops", agent.planner_name().unwrap_or_default(), mode);
            let o = agent.run_task(&task, &TermUi);
            println!("turns {} · tokens in {} / out {}", o.turns, o.input_tokens, o.output_tokens);
            if !o.done {
                bail!("task did not finish");
            }
            Ok(())
        }
        Cmd::Demo { mode } => {
            prepare_live(mode)?;
            windfall_win::hooks::reset();
            let mut agent = make_agent(&cfg, mode, Some("fake:demo"))?;
            println!("Windfall demo (scripted model, {mode}). Nothing is sent anywhere.");
            agent.run_task("Open Notepad and type a greeting", &TermUi);
            Ok(())
        }
        Cmd::Observe { save, monitor } => {
            let mut agent = Agent::new(cfg, Mode::DryRun, None);
            let (jpeg, text) = agent.observe_now(monitor)?;
            print!("{text}");
            println!("(screenshot {} KB, ~{} image tokens)", jpeg.len() / 1024, {
                let m = agent.last.as_ref().map(|l| l.mapping).unwrap();
                m.image_w * m.image_h / 750
            });
            if let Some(p) = save {
                std::fs::write(&p, jpeg)?;
                println!("saved {}", p.display());
            }
            Ok(())
        }
        Cmd::Act { lines, mode } => {
            prepare_live(mode)?;
            windfall_win::hooks::reset();
            let mut agent = Agent::new(cfg, mode, None);
            for r in agent.act_lines(&split_semicolons_outside_quotes(&lines), &TermUi) {
                println!("{r}");
            }
            Ok(())
        }
        Cmd::Mcp { http, mode } => {
            prepare_live(mode)?;
            mcp::serve(cfg, mode, http)
        }
        Cmd::Doctor => doctor::run(&cfg),
        Cmd::Live { model, mode, voice, language, no_screen, headphones, check, say, seconds } => {
            let model = model.unwrap_or_else(|| cfg.live_model.clone());
            let audio = !check && say.is_none();
            let opts = live::LiveOpts { model, mode, voice, language, screen: !no_screen && !check, headphones, check, audio, say: say.clone(), ..Default::default() };
            let (tx, rx) = crossbeam_channel::unbounded();
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            if say.is_some() {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(seconds));
                    stop.store(true, std::sync::atomic::Ordering::SeqCst);
                });
            }
            let printer = std::thread::spawn(move || {
                for e in rx {
                    match e {
                        live::LiveEvent::Status(s) => println!("· {s}"),
                        live::LiveEvent::You(t) => println!("🎙 you: {t}"),
                        live::LiveEvent::Gemini(t) => println!("🔊 gemini: {t}"),
                        live::LiveEvent::Tool { name, result, error } => println!("  {} {name}: {result}", if error { "✖" } else { "⚙" }),
                        live::LiveEvent::Error(_) => {} // printed once by main
                        live::LiveEvent::Ended(t) => println!("■ {t}"),
                    }
                }
            });
            println!("Windfall Live · talk normally · Esc twice ends{}", if opts.screen { " · your screen is shared with Gemini while this runs" } else { "" });
            let r = live::run(cfg, opts, tx, stop);
            let _ = printer.join();
            r
        }
        Cmd::Explore { app, deep } => explore(&cfg, app, deep),
        Cmd::Learned { forget, forget_lesson } => {
            if let Some(id) = forget_lesson {
                let gone = windfall_agent::learn::forget_lesson(id)?;
                println!("{}", if gone { format!("Forgot lesson {id}.") } else { format!("No lesson {id}.") });
                return Ok(());
            }
            learned(forget)
        }
        Cmd::Models { vendor } => {
            for m in windfall_llm::list_models(&vendor, &cfg, &key_lookup)? {
                println!("{vendor}:{m}");
            }
            Ok(())
        }
        Cmd::Speed { provider } => speed(&cfg, provider.as_deref()),
        Cmd::DecideCheck { task } => decide_check(&cfg, &task),
        Cmd::Windows { find } => {
            use windfall_win::winlist;
            let target = windfall_agent::observe::target_window();
            for w in winlist::app_windows() {
                let tag = if winlist::is_minimized(&w) { "minimized" } else if winlist::is_floating(&w) { "floating" } else { "" };
                let mark = if target.as_ref().is_some_and(|t| t.hwnd == w.hwnd) { "->" } else { "  " };
                println!("{mark} {:<22} {:<10} {}", w.exe, tag, w.title.chars().take(60).collect::<String>());
            }
            if let Some(f) = winlist::foreground() {
                println!("foreground: {} {}{}", f.exe, f.title.chars().take(60).collect::<String>(), if winlist::is_floating(&f) { " (floating: ignored)" } else { "" });
            }
            if let Some(n) = find {
                match winlist::find_window(&n) {
                    Some(w) => {
                        println!("switch {n:?} -> {} {}", w.exe, w.title.chars().take(60).collect::<String>());
                        if let Some(t) = windfall_agent::exec::tab_part(&n, &w.title) {
                            match windfall_agent::exec::find_tab(&w, &t) {
                                Ok((_, name)) => println!("   then selects tab {name:?} (not pressed here)"),
                                Err(e) => println!("   tab {t:?}: {e}"),
                            }
                        }
                    }
                    None => println!("switch {n:?} -> no match"),
                }
            }
            Ok(())
        }
        Cmd::DecideStats => {
            println!("{}", windfall_llm::decision::stats_report());
            Ok(())
        }
        Cmd::Teach { text, app } => {
            let l = windfall_agent::learn::add_lesson(&text, app.as_deref().unwrap_or(""), "you")?;
            println!("Learned #{}: {} ({})", l.id, l.text, if l.app == "*" { "all apps" } else { &l.app });
            Ok(())
        }
        Cmd::Connect { client } => connect::print(&client),
        Cmd::Key { action, name } => {
            if action == "delete" {
                windfall_win::credentials::delete(&name)?;
                println!("deleted {name}");
                return Ok(());
            }
            print!("Paste the value for {name} and press Enter: ");
            std::io::stdout().flush()?;
            let mut s = String::new();
            std::io::stdin().read_line(&mut s)?;
            if s.trim().is_empty() {
                bail!("nothing entered");
            }
            windfall_win::credentials::write(&name, s.trim())?;
            println!("saved {name} in Windows Credential Manager (target windfall:{name})");
            Ok(())
        }
        Cmd::Config => {
            println!("{}", Config::path().display());
            println!("{}", toml_string(&cfg));
            Ok(())
        }
    }
}

fn split_semicolons_outside_quotes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_quote: Option<char> = None;
    let mut escaped = false;
    for ch in input.chars() {
        if let Some(q) = in_quote {
            out.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                in_quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                in_quote = Some(ch);
                out.push(ch);
            }
            ';' => out.push('\n'),
            _ => out.push(ch),
        }
    }
    out
}

fn explore(cfg: &Config, app: Option<String>, deep: bool) -> Result<()> {
    use windfall_agent::knowledge;
    if deep {
        windfall_win::hooks::Hooks::install()?;
        windfall_win::hooks::reset();
    }
    let target = match app {
        Some(a) => {
            let gate = windfall_core::safety::Gate::new(cfg.safety.clone());
            let cx = windfall_core::safety::GateContext {
                mode: if deep { Mode::Background } else { Mode::DryRun },
                app: "",
                elements: &[],
                focused: None,
                secure_desktop: windfall_win::desktop::secure_desktop_active(),
                held: &[],
            };
            // Always gate Command::Open even for shallow explore.
            let open_cx = windfall_core::safety::GateContext { mode: Mode::Background, ..cx };
            match gate.check(&windfall_core::command::Command::Open { name: a.clone() }, &open_cx) {
                windfall_core::safety::Verdict::Allow => {}
                windfall_core::safety::Verdict::Deny(why) => bail!("denied opening {a:?}: {why}"),
                windfall_core::safety::Verdict::Confirm(what) => {
                    if !TermUi.confirm(&what, Duration::from_secs(cfg.safety.confirm_timeout_s.max(5))) {
                        bail!("declined opening {a:?}: {what}");
                    }
                }
            }
            println!("opening {a}…");
            knowledge::open_and_find(&a, Duration::from_secs(10))?
        }
        None => {
            for n in (1..=3).rev() {
                println!("switch to the app to explore… {n}");
                std::thread::sleep(Duration::from_secs(1));
            }
            windfall_win::winlist::foreground().ok_or_else(|| anyhow::anyhow!("no window in front"))?
        }
    };
    println!("Exploring {} \"{}\"{}", target.exe, target.title, if deep { " (deep: tabs and menus; Esc twice stops)" } else { "" });
    let (map, report) = knowledge::learn(&target, deep, &|p| println!("  · {p}"))?;
    let path = knowledge::AppMap::path(&map.exe);
    println!("{report}");
    for (section, items) in &map.sections {
        println!("[{section}] {} controls", items.len());
    }
    println!("{} controls saved to {}", map.count(), path.display());
    println!("Tasks in {} now start with: {}", map.exe, map.summary("", 300));
    Ok(())
}


/// One real decision about the window in front, with timing.
fn decide_check(cfg: &Config, task: &str) -> Result<()> {
    let mut c = cfg.clone();
    if c.decide.mode == "off" {
        c.decide.mode = "shadow".into();
    }
    // A check should show slow answers, not hide them behind the turn timeout.
    c.decide.timeout_ms = c.decide.timeout_ms.max(15_000);
    let d = windfall_llm::decision::make(&c, &key_lookup).ok_or_else(|| anyhow::anyhow!("no Gemini key: run `windfall key set GEMINI_API_KEY`"))?;
    let opts = windfall_agent::observe::ObserveOpts { monitor: None, region: None, max_long_edge: 1024, quality: 60, elements: true, max_elements: c.vision.max_elements, set_of_marks: c.vision.set_of_marks, ocr_fallback: c.vision.ocr_fallback, occluded_window: false };
    let snap = windfall_agent::observe::observe(&opts)?;
    let table = windfall_core::elements::table(&snap.elements, &snap.mapping, c.vision.max_elements);
    let choices = windfall_agent::decision_choices(&snap.elements);
    println!("{} · {} controls offered · task {task:?}", snap.target.as_ref().map(|t| t.exe.as_str()).unwrap_or("desktop"), choices.len());
    let t = std::time::Instant::now();
    d.warm();
    println!("  connection warmed in {} ms", t.elapsed().as_millis());
    for (label, img) in [("text + image", Some(snap.image.jpeg.as_slice())), ("text only", None)] {
        d.set_image(img.is_some());
        for run in 1..=2 {
            match d.decide(task, &table, img, &choices) {
                Ok(r) => {
                    let what = r.next.strip_prefix('e').and_then(|n| n.parse::<u32>().ok()).and_then(|id| snap.elements.iter().find(|e| e.id == id)).map(|e| format!("{} \"{}\"", e.role, e.name)).unwrap_or_else(|| r.next.clone());
                    println!("  {label} #{run}: {} ms · next {what} (p {:.2}, confidence {:.2}) · done {:.2}", r.ms, r.next_probability, r.next_confidence, r.done);
                }
                Err(e) => println!("  {label} #{run}: error: {e:#}"),
            }
        }
    }
    Ok(())
}

fn learned(forget: bool) -> Result<()> {
    use windfall_agent::knowledge;
    let dir = windfall_core::config::data_dir();
    if forget {
        let _ = std::fs::remove_dir_all(dir.join("apps"));
        let _ = std::fs::remove_file(dir.join("recipes.jsonl"));
        let _ = std::fs::remove_file(dir.join("lessons.jsonl"));
        let _ = std::fs::remove_file(windfall_core::intent::learned_file(&dir));
        println!("Forgot all lessons, wordings, app maps and recipes.");
        return Ok(());
    }
    if let Some(s) = windfall_agent::housekeeping::insights_summary() {
        println!("Past sessions (condensed, raw logs deleted): {s}");
    }
    let ls = windfall_agent::learn::lessons();
    println!("Lessons ({}):", ls.len());
    for l in &ls {
        let state = if l.retired { " · retired" } else { "" };
        println!("  #{:<3} [{}] {} · used {} · {}✓ {}✗{state} · {}", l.id, l.source, l.app, l.uses, l.wins, l.losses, l.text);
    }
    let words = std::fs::read_to_string(windfall_core::intent::learned_file(&dir)).unwrap_or_default();
    println!("Wordings ({}):", words.lines().count());
    for l in words.lines().rev().take(30) {
        println!("  {}", l.strip_prefix("? ").map_or(l.to_string(), |l| format!("{l} (seen once, not used yet)")));
    }
    println!("App maps ({}):", dir.join("apps").display());
    if let Ok(rd) = std::fs::read_dir(dir.join("apps")) {
        for e in rd.flatten() {
            if let Some(m) = std::fs::read(e.path()).ok().and_then(|b| serde_json::from_slice::<knowledge::AppMap>(&b).ok()) {
                println!("  {:<24} {:>4} controls · explored {}", m.exe, m.count(), m.explored);
            }
        }
    }
    let rs = knowledge::recipes();
    println!("Recipes ({}):", rs.len());
    for r in rs.iter().rev().take(30) {
        let fast = if windfall_agent::learn::replayable(r) && r.losses < 2 { " · replays without the model" } else { "" };
        let best = if r.secs > 0.0 { format!(" · best {:.1} s", r.secs) } else { String::new() };
        println!("  {} · {} · {} steps · {}✓ {}✗{best}{fast} · {}", r.when, r.app, r.steps.len(), r.wins, r.losses, r.task);
    }
    Ok(())
}

fn toml_string(cfg: &Config) -> String {
    // Re-serialise through serde_json → readable without pulling toml here.
    serde_json::to_string_pretty(cfg).unwrap_or_default()
}
