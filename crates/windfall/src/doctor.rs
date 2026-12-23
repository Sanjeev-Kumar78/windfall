//! `windfall doctor`: what works, what is missing, in plain words. Never prints key values.

use anyhow::Result;
use windfall_core::Config;
use windfall_llm::{key_env, ProviderSpec, VENDORS};
use windfall_win::{capture, desktop, hooks, launch, winlist};

fn line(ok: bool, what: &str, fix: &str) {
    if ok {
        println!("  ✔ {what}");
    } else {
        println!("  ✖ {what}\n      → {fix}");
    }
}

pub fn run(cfg: &Config) -> Result<()> {
    println!("Windfall doctor\n");
    println!("Config: {}", Config::path().display());
    println!("Model:  {}\n", cfg.provider);

    let mons = capture::monitors();
    println!("Displays:");
    for m in &mons {
        println!("  {} {}x{} at {},{}{}", m.index, m.rect.w, m.rect.h, m.rect.x, m.rect.y, if m.primary { " (primary)" } else { "" });
    }
    let cap = capture::capture(windfall_core::Rect::new(mons[0].rect.x, mons[0].rect.y, 200, 200));
    println!();
    line(cap.is_ok(), "Screen capture works", "Run from an unlocked, interactive desktop session (not a service or a disconnected RDP session).");
    line(!desktop::secure_desktop_active(), "Normal desktop has input (no UAC prompt or lock screen)", "Unlock the PC / answer the UAC prompt.");
    let uia_ok = winlist::foreground().and_then(|w| windfall_win::uia::snapshot(w.hwnd, 20).ok()).is_some();
    line(uia_ok, "UI Automation reads the front window", "Some apps expose no accessibility tree; Windfall falls back to pixels there.");
    let hooks_ok = hooks::Hooks::install().is_ok();
    line(hooks_ok, "Esc-twice stop hook installed", "Security software may block low-level hooks; live modes stay off without it.");
    line(!winlist::self_elevated(), "Windfall runs without admin rights (recommended)", "Admin windows need an admin Windfall; prefer running apps normally.");

    println!("\nModel keys (names only):");
    let spec = ProviderSpec::parse(&cfg.provider).ok();
    for (vendor, example) in VENDORS {
        if let Some(env) = key_env(vendor) {
            let have = crate::key_lookup(env).is_some();
            let mark = if have { "✔" } else { "·" };
            let current = spec.as_ref().map(|s| s.vendor == *vendor).unwrap_or(false);
            println!("  {mark} {env:<26} {}{}", example, if current { "   ← selected" } else { "" });
        }
    }
    if let Some(s) = &spec {
        if let Some(env) = key_env(&s.vendor) {
            if crate::key_lookup(env).is_none() {
                println!("\n  The selected model needs {env}. Save it with:\n      windfall key set {env}\n  or pick a local model: provider = \"ollama:qwen3-vl:8b\" (Ollama) / \"lmstudio:<model>\".");
            }
        }
    }
    println!("\nLocal model servers:");
    for (name, url) in [("Ollama", "http://127.0.0.1:11434/api/tags"), ("LM Studio", "http://127.0.0.1:1234/v1/models")] {
        let ok = std::process::Command::new("curl.exe")
            .args(["-s", "-m", "1", "-o", "NUL", "-w", "%{http_code}", url])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).starts_with('2'))
            .unwrap_or(false);
        println!("  {} {name} {}", if ok { "✔" } else { "·" }, if ok { "answering" } else { "not running" });
    }
    println!("\nOptional:");
    match launch::powertoys_path() {
        Some(p) => println!("  ✔ PowerToys installed ({}){}", p.display(), if launch::powertoys_running() { ", running" } else { ", not running" }),
        None => println!("  · PowerToys not installed (optional: FancyZones and Command Palette work alongside Windfall)"),
    }
    println!("\nMCP: add to Claude Desktop / Claude Code / Codex / Cursor with command `{}` and args [\"mcp\"].", std::env::current_exe()?.display());
    Ok(())
}
