//! `%APPDATA%\Windfall\config.toml`. API keys never live here.

use crate::mode::Mode;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Planner, as `vendor:model` (see docs/02-ARCHITECTURE.md §7).
    pub provider: String,
    /// Mode the GUI starts in.
    pub mode: Mode,
    /// Drive mode must be allowed once before it can be picked.
    pub allow_drive: bool,
    pub agent: AgentConfig,
    pub vision: VisionConfig,
    pub safety: SafetyConfig,
    pub hotkeys: HotkeyConfig,
    pub voice: VoiceConfig,
    /// Base URL overrides per vendor, e.g. ollama = "http://localhost:11434/v1".
    pub base_urls: BTreeMap<String, String>,
    /// Per-app notes: exe name → notes the model follows only in that app.
    pub notes: BTreeMap<String, Vec<String>>,
    /// Models to fall back to, in order, when the planner hits a rate limit,
    /// quota, 404 or outage before answering. "auto" = Claude if its key is
    /// saved, then a local Ollama model if Ollama is running.
    pub fallbacks: Vec<String>,
    /// Gemini Live models to try, in order, when the Live model hits a quota
    /// or 404 (e.g. ["gemini-live-2.5-flash"]). Empty: none.
    /// Gemini Live model for the Live button and `windfall live`.
    pub live_model: String,
    pub live_fallbacks: Vec<String>,
    /// Keep the panel above other windows.
    pub panel_on_top: bool,
    pub learn: LearnConfig,
    pub decide: DecideConfig,
    pub retention: RetentionConfig,
}

/// What is kept on disk (see windfall-agent::housekeeping).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RetentionConfig {
    /// Keep raw per-task run logs instead of condensing them when a session ends.
    pub keep_run_logs: bool,
    /// Days of MCP audit log to keep.
    pub audit_days: u32,
}

impl Default for RetentionConfig {
    fn default() -> Self {
        Self { keep_run_logs: false, audit_days: 30 }
    }
}

/// Fast decisions with Gemini Decision 2 (see windfall-llm::decision).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DecideConfig {
    /// "shadow" (run alongside the planner and measure), "on" (act when
    /// confident), or "off". Needs GEMINI_API_KEY.
    pub mode: String,
    pub model: String,
    /// Act only when both the choice probability and confidence reach this.
    pub min_confidence: f32,
    pub timeout_ms: u64,
    /// Send the screenshot too. Measured on this PC (warm connection): ~1.5 s
    /// with it and confidence 0.89; ~0.75 s text-only and confidence 0.71.
    pub image: bool,
}

impl Default for DecideConfig {
    fn default() -> Self {
        Self { mode: "shadow".into(), model: "gemini-decision-2".into(), min_confidence: 0.85, timeout_ms: 2500, image: true }
    }
}

/// Self-improvement (see windfall-agent::learn).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LearnConfig {
    /// Put lessons (yours and learned) into prompts.
    pub lessons: bool,
    /// Replay a near-identical earlier task without the model.
    pub replay: bool,
    /// After a hard task, ask the model for up to two lessons (one small call).
    pub reflect: bool,
}

impl Default for LearnConfig {
    fn default() -> Self {
        Self { lessons: true, replay: true, reflect: true }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentConfig {
    pub max_turns: u32,
    pub max_lines_per_turn: usize,
    /// Wall-clock limit for one task, seconds.
    pub max_seconds: u64,
    /// Seconds to wait for a model to start answering before the next fallback
    /// takes the turn; 0 waits as long as it takes.
    pub max_wait_s: u64,
    pub max_output_tokens: u32,
    /// Effort hint for providers that take one (Anthropic, OpenAI reasoning).
    pub effort: String,
    /// Turns of history kept as text.
    pub history_turns: usize,
    /// Approximate input-token budget per turn (local models with small contexts).
    pub context_tokens: u32,
    /// Ollama context size.
    pub num_ctx: u32,
    /// Speak `say` lines with Windows speech.
    pub speak_replies: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VisionConfig {
    /// Longest edge of the screenshot sent to the model.
    pub max_long_edge: u32,
    pub jpeg_quality: u8,
    /// Max elements listed per turn.
    pub max_elements: usize,
    /// Send the element table (UI Automation).
    pub elements: bool,
    /// Settle: wait up to this many ms for the screen to stop changing after acting.
    pub settle_ms: u64,
    /// Draw compact numbered `#N` badges on up to 40 interactive controls inside the screenshot (Set-of-Marks).
    pub set_of_marks: bool,
    /// Run built-in offline Windows OCR when UI Automation returns fewer than 3 elements.
    pub ocr_fallback: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SafetyConfig {
    /// Ask before every action.
    pub confirm_all: bool,
    /// Never ask (deny rules still apply).
    pub confirm_none: bool,
    /// Seconds before a confirmation auto-cancels.
    pub confirm_timeout_s: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    /// Show the Ask panel.
    pub ask: String,
    /// Push to talk (voice feature).
    pub talk: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceConfig {
    /// `openai:gpt-4o-mini-transcribe`, `groq:whisper-large-v3-turbo`,
    /// or `local:http://127.0.0.1:8178/v1` (whisper.cpp server).
    pub stt: String,
    pub language: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            provider: "anthropic:claude-opus-5-5".into(),
            mode: Mode::Background,
            allow_drive: false,
            agent: AgentConfig::default(),
            vision: VisionConfig::default(),
            safety: SafetyConfig { confirm_timeout_s: 20, ..Default::default() },
            hotkeys: HotkeyConfig::default(),
            voice: VoiceConfig::default(),
            base_urls: BTreeMap::new(),
            notes: BTreeMap::new(),
            fallbacks: vec!["auto".into()],
            live_model: "gemini-4-live".into(),
            live_fallbacks: Vec::new(),
            panel_on_top: true,
            learn: LearnConfig::default(),
            decide: DecideConfig::default(),
            retention: RetentionConfig::default(),
        }
    }
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self {
            max_turns: 25,
            max_lines_per_turn: 8,
            max_seconds: 600,
            max_wait_s: 15,
            max_output_tokens: 4096,
            effort: "low".into(),
            history_turns: 6,
            context_tokens: 24_000,
            num_ctx: 16_384,
            speak_replies: false,
        }
    }
}

impl Default for VisionConfig {
    fn default() -> Self {
        Self {
            max_long_edge: 1280,
            jpeg_quality: 88,
            max_elements: 120,
            elements: true,
            settle_ms: 1500,
            set_of_marks: true,
            ocr_fallback: true,
        }
    }
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self { ask: "ctrl+alt+space".into(), talk: "ctrl+alt+v".into() }
    }
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self { stt: "openai:gpt-4o-mini-transcribe".into(), language: String::new() }
    }
}

pub fn config_dir() -> PathBuf {
    directories::ProjectDirs::from("", "", "Windfall")
        .map(|d| d.config_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Where learned data lives (`WINDFALL_DATA_DIR` overrides, e.g. for a
/// portable install or a clean test run).
pub fn data_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("WINDFALL_DATA_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    directories::ProjectDirs::from("", "", "Windfall")
        .map(|d| d.data_local_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

impl Config {
    pub fn path() -> PathBuf {
        config_dir().join("config.toml")
    }

    /// Load the config, or defaults when there is none. A broken file is an error,
    /// never silently replaced.
    pub fn load() -> Result<Config> {
        let p = Self::path();
        match std::fs::read_to_string(&p) {
            Ok(s) => toml::from_str(&s).with_context(|| format!("reading {}", p.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
            Err(e) => Err(e).with_context(|| format!("reading {}", p.display())),
        }
    }

    pub fn save(&self) -> Result<()> {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let p = Self::path();
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = p.with_extension(format!("toml.{}.{n}.tmp", std::process::id()));
        std::fs::write(&tmp, toml::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, &p)?;
        Ok(())
    }

    /// Notes for an app, matched on exe name without extension, case-insensitive.
    pub fn notes_for(&self, exe: &str) -> Vec<String> {
        let lower = exe.to_ascii_lowercase();
        let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
        self.notes
            .iter()
            .filter(|(k, _)| {
                let kl = k.to_ascii_lowercase();
                kl.strip_suffix(".exe").unwrap_or(&kl) == stem
            })
            .flat_map(|(_, v)| v.iter().cloned())
            .take(5)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_partial() {
        let c = Config::default();
        let s = toml::to_string_pretty(&c).unwrap();
        let back: Config = toml::from_str(&s).unwrap();
        assert_eq!(back.provider, c.provider);
        let partial: Config = toml::from_str("provider = \"ollama:qwen3-vl\"\n[vision]\nmax_long_edge = 1024\n").unwrap();
        assert_eq!(partial.vision.max_long_edge, 1024);
        assert_eq!(partial.vision.jpeg_quality, 88);
        assert_eq!(partial.mode, Mode::Background);
    }
}
