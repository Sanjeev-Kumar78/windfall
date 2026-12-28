//! Planner providers. Every provider streams plain text; the agent splits it
//! into command lines and runs each line as soon as it is complete.

mod anthropic;
mod compat;
mod fake;
pub mod decision;
pub mod fallback;
mod gemini;
mod ollama;
mod openai;
mod sse;
pub mod stt;

use anyhow::{bail, Result};
use std::time::{Duration, Instant};
use windfall_core::prompt::TurnRequest;
use windfall_core::Config;

#[derive(Debug, Clone, Default)]
pub struct Usage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub first_token_ms: Option<u64>,
    pub total_ms: u64,
}

pub trait Planner: Send {
    fn name(&self) -> String;
    /// Stream text deltas for one turn. `on_delta` returns false to cancel.
    fn plan(&mut self, req: &TurnRequest, on_delta: &mut dyn FnMut(&str) -> bool) -> Result<Usage>;
    /// Open the connection ahead of the first turn (TLS handshake, model load).
    fn warm(&self) {}
    /// Smaller screenshots for local models.
    fn preferred_long_edge(&self) -> Option<u32> {
        None
    }
    /// A copy that shares the connection, so a request can run on its own thread
    /// and be left behind when it hangs.
    fn duplicate(&self) -> Option<Box<dyn Planner>> {
        None
    }
    /// A one-line note for the user after a turn (e.g. "fell back to ollama").
    fn take_notice(&mut self) -> Option<String> {
        None
    }
}

/// Looks up an API key by environment-variable name (env first, then the
/// Windows Credential Manager in the app).
pub type KeyLookup<'a> = &'a dyn Fn(&str) -> Option<String>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderSpec {
    pub vendor: String,
    pub model: String,
}

impl ProviderSpec {
    pub fn parse(s: &str) -> Result<ProviderSpec> {
        let s = s.trim();
        let (vendor, model) = s.split_once(':').unwrap_or((s, ""));
        if vendor.is_empty() {
            bail!("provider must look like vendor:model, e.g. anthropic:claude-opus-5-5");
        }
        Ok(ProviderSpec { vendor: vendor.to_ascii_lowercase(), model: model.to_string() })
    }
}

/// Environment variable holding the key for a vendor (None: no key needed).
pub fn key_env(vendor: &str) -> Option<&'static str> {
    Some(match vendor {
        "anthropic" => "ANTHROPIC_API_KEY",
        "openai" => "OPENAI_API_KEY",
        "gemini" | "google" => "GEMINI_API_KEY",
        "openrouter" => "OPENROUTER_API_KEY",
        "deepseek" => "DEEPSEEK_API_KEY",
        "groq" => "GROQ_API_KEY",
        "xai" => "XAI_API_KEY",
        "mistral" => "MISTRAL_API_KEY",
        "openai-compatible" => "OPENAI_COMPATIBLE_API_KEY",
        _ => return None,
    })
}

pub const VENDORS: &[(&str, &str)] = &[
    ("anthropic", "anthropic:claude-opus-5-5"),
    ("openai", "openai:<model>"),
    ("gemini", "gemini:<model>"),
    ("openrouter", "openrouter:anthropic/claude-haiku-5.5"),
    ("ollama", "ollama:qwen3-vl:8b"),
    ("lmstudio", "lmstudio:<loaded model>"),
    ("vllm", "vllm:<model>"),
    ("deepseek", "deepseek:<model>"),
    ("groq", "groq:<model>"),
    ("openai-compatible", "openai-compatible:<model> (set base_urls.openai-compatible)"),
    ("fake", "fake:demo (offline, scripted)"),
];

fn base_url(cfg: &Config, vendor: &str, default: &str) -> String {
    cfg.base_urls
        .get(vendor)
        .cloned()
        .or_else(|| std::env::var(format!("WINDFALL_{}_BASE_URL", vendor.to_ascii_uppercase().replace('-', "_"))).ok())
        .unwrap_or_else(|| default.to_string())
        .trim_end_matches('/')
        .to_string()
}

pub(crate) fn http() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(300))
        .pool_idle_timeout(Duration::from_secs(90))
        .tcp_keepalive(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("windfall/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("http client")
}

/// Remove a secret from text before it is shown or logged.
pub(crate) fn scrub(text: &str, secret: &str) -> String {
    if secret.len() >= 8 {
        text.replace(secret, "[key]")
    } else {
        text.to_string()
    }
}

pub(crate) fn need_key(vendor: &str, keys: KeyLookup) -> Result<String> {
    let env = key_env(vendor).unwrap_or("API_KEY");
    match keys(env) {
        Some(k) if !k.trim().is_empty() => Ok(k.trim().to_string()),
        _ => bail!("no API key for {vendor}: set {env} or save it in Settings"),
    }
}

/// Tried in this order when the chosen Gemini model is limited or missing.
/// Measured 2026-12-28: Flash-Lite spoke after 0.7-2.6 s; the full Flash models
/// took 6-47 s or never answered.
const GEMINI_SIBLINGS: [&str; 2] = ["gemini:gemini-3.5-flash-lite", "gemini:gemini-3.1-flash-lite"];

/// The configured planner plus its fallbacks (`fallbacks` in config; "auto"
/// adds Gemini Flash-Lite models when Gemini is the main provider, Claude when
/// its key is saved and a local Ollama model when Ollama runs).
/// Fallbacks that cannot be built (no key) are left out silently; if the
/// primary cannot be built, the fallbacks still run.
pub fn make_planner(spec: &str, cfg: &Config, keys: KeyLookup) -> Result<Box<dyn Planner>> {
    let primary = make_one(spec, cfg, keys);
    if spec.starts_with("fake") {
        return primary;
    }
    let mut specs: Vec<String> = Vec::new();
    for f in &cfg.fallbacks {
        if f.trim().eq_ignore_ascii_case("auto") {
            // Gemini limits each model separately: the same key often still works
            // on another model.
            let vendor = spec.split(':').next().unwrap_or("").trim();
            if vendor.eq_ignore_ascii_case("gemini") || vendor.eq_ignore_ascii_case("google") {
                specs.extend(GEMINI_SIBLINGS.map(String::from));
            }
            if keys("ANTHROPIC_API_KEY").map(|k| !k.trim().is_empty()).unwrap_or(false) {
                specs.push("anthropic:claude-opus-5-5".into());
            }
            if let Some(m) = ollama::local_model(&base_url(cfg, "ollama", "http://127.0.0.1:11434")) {
                specs.push(format!("ollama:{m}"));
            }
        } else if !f.trim().is_empty() {
            specs.push(f.trim().to_string());
        }
    }
    let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());
    specs.retain(|s| !same(s, spec));
    specs.dedup_by(|a, b| same(a, b));
    let mut chain: Vec<Box<dyn Planner>> = Vec::new();
    let primary_err = match primary {
        Ok(p) => {
            chain.push(p);
            None
        }
        Err(e) => Some(e),
    };
    for s in &specs {
        if let Ok(p) = make_one(s, cfg, keys) {
            chain.push(p);
        }
    }
    match (chain.len(), primary_err) {
        (0, Some(e)) => Err(e),
        (0, None) => unreachable!(),
        // Even one model goes in a chain: it retries a brief overload once.
        (_, _) => Ok(Box::new(fallback::Chain::new(chain).with_max_wait(cfg.agent.max_wait_s))),
    }
}

/// One provider, no fallbacks.
pub fn make_one(spec: &str, cfg: &Config, keys: KeyLookup) -> Result<Box<dyn Planner>> {
    let p = ProviderSpec::parse(spec)?;
    let model = |default: &str| if p.model.is_empty() { default.to_string() } else { p.model.clone() };
    Ok(match p.vendor.as_str() {
        "anthropic" | "claude" => Box::new(anthropic::Anthropic::new(
            base_url(cfg, "anthropic", "https://api.anthropic.com"),
            need_key("anthropic", keys)?,
            model("claude-opus-5-5"),
        )),
        "openai" => {
            if p.model.is_empty() {
                bail!("name an OpenAI model, e.g. openai:<model id>");
            }
            Box::new(openai::OpenAi::new(base_url(cfg, "openai", "https://api.openai.com/v1"), need_key("openai", keys)?, p.model.clone()))
        }
        "gemini" | "google" => {
            if p.model.is_empty() {
                bail!("name a Gemini model, e.g. gemini:<model id>");
            }
            Box::new(gemini::Gemini::new(
                base_url(cfg, "gemini", "https://generativelanguage.googleapis.com/v1beta"),
                need_key("gemini", keys)?,
                p.model.clone(),
            ))
        }
        "ollama" => Box::new(ollama::Ollama::new(
            base_url(cfg, "ollama", "http://127.0.0.1:11434"),
            model("qwen3-vl:8b"),
            cfg.agent.num_ctx,
        )),
        "fake" => Box::new(fake::Fake::new(&p.model)),
        vendor => {
            let (default_base, needs_key) = match vendor {
                "openrouter" => ("https://openrouter.ai/api/v1", true),
                "lmstudio" => ("http://127.0.0.1:1234/v1", false),
                "vllm" => ("http://127.0.0.1:8000/v1", false),
                "deepseek" => ("https://api.deepseek.com/v1", true),
                "groq" => ("https://api.groq.com/openai/v1", true),
                "xai" => ("https://api.x.ai/v1", true),
                "mistral" => ("https://api.mistral.ai/v1", true),
                "openai-compatible" | "compat" => ("http://127.0.0.1:8080/v1", false),
                other => bail!("unknown provider {other:?}; known: {}", VENDORS.iter().map(|v| v.0).collect::<Vec<_>>().join(", ")),
            };
            let vendor = if vendor == "compat" { "openai-compatible" } else { vendor };
            let key = if needs_key {
                Some(need_key(vendor, keys)?)
            } else {
                key_env(vendor).and_then(|e| keys(e)).filter(|k| !k.is_empty())
            };
            if p.model.is_empty() {
                bail!("name a model, e.g. {vendor}:<model id>");
            }
            let local = !needs_key;
            Box::new(compat::Compat::new(vendor.to_string(), base_url(cfg, vendor, default_base), key, p.model.clone(), local))
        }
    })
}

/// Shared timing wrapper used by providers.
pub(crate) struct Clock {
    start: Instant,
    first: Option<u64>,
}

impl Clock {
    pub fn start() -> Self {
        Self { start: Instant::now(), first: None }
    }
    pub fn mark_first(&mut self) {
        if self.first.is_none() {
            self.first = Some(self.start.elapsed().as_millis() as u64);
        }
    }
    pub fn finish(&self, mut u: Usage) -> Usage {
        u.first_token_ms = self.first;
        u.total_ms = self.start.elapsed().as_millis() as u64;
        u
    }
}

pub(crate) fn b64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_spec() {
        assert_eq!(ProviderSpec::parse("ollama:qwen3-vl:8b").unwrap(), ProviderSpec { vendor: "ollama".into(), model: "qwen3-vl:8b".into() });
        assert_eq!(ProviderSpec::parse("openrouter:anthropic/claude-haiku-5.5").unwrap().model, "anthropic/claude-haiku-5.5");
        assert!(ProviderSpec::parse(":x").is_err());
    }

    #[test]
    fn missing_key_is_clear() {
        let cfg = Config::default();
        let none = |_: &str| None;
        let err = make_planner("anthropic:claude-opus-5-5", &cfg, &none).err().unwrap().to_string();
        assert!(err.contains("ANTHROPIC_API_KEY"), "{err}");
        assert!(make_planner("lmstudio:qwen", &cfg, &none).is_ok());
        assert!(make_planner("fake:demo", &cfg, &none).is_ok());
        assert!(make_planner("nope:x", &cfg, &none).is_err());
    }

    #[test]
    fn scrubs() {
        assert_eq!(scrub("bad key sk-1234567890 here", "sk-1234567890"), "bad key [key] here");
    }
}

/// Models a provider offers with the saved key (or the running local server),
/// for pickers. Chat-capable models only where the API says so.
pub fn list_models(vendor: &str, cfg: &Config, keys: KeyLookup) -> Result<Vec<String>> {
    use serde_json::Value;
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(concat!("windfall/", env!("CARGO_PKG_VERSION")))
        .build()?;
    let vendor = vendor.to_ascii_lowercase();
    let get = |rb: reqwest::blocking::RequestBuilder, secret: &str| -> Result<Value> {
        // One retry: on some networks the first connection fails outright.
        let resp = match rb.try_clone().map(|r| r.send()) {
            Some(Ok(r)) => r,
            _ => rb.send()?,
        };
        if !resp.status().is_success() {
            return Err(sse::http_error(&vendor, resp, secret));
        }
        Ok(resp.json()?)
    };
    let ids = |v: &Value| -> Vec<String> {
        v["data"].as_array().map(|a| a.iter().filter_map(|m| m["id"].as_str().map(str::to_string)).collect()).unwrap_or_default()
    };
    let mut out: Vec<String> = match vendor.as_str() {
        "gemini" | "google" | "gemini-live" => {
            // Live models only stream both ways (bidiGenerateContent); planners use generateContent.
            let method = if vendor == "gemini-live" { "bidiGenerateContent" } else { "generateContent" };
            let key = need_key("gemini", keys)?;
            let base = base_url(cfg, "gemini", "https://generativelanguage.googleapis.com/v1beta");
            let v = get(client.get(format!("{base}/models?pageSize=1000")).header("x-goog-api-key", &key), &key)?;
            v["models"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter(|m| {
                            m["supportedGenerationMethods"].as_array().is_some_and(|g| {
                                g.iter().any(|x| {
                                    x == method
                                        // Live Interactions models (gemini-live-duplex-1) list an interactions method instead.
                                        || (vendor == "gemini-live" && x.as_str().is_some_and(|s| s.to_lowercase().contains("interaction")) && m["name"].as_str().is_some_and(|n| n.contains("live")))
                                })
                            })
                        })
                        .filter_map(|m| m["name"].as_str().map(|n| n.trim_start_matches("models/").to_string()))
                        .collect()
                })
                .unwrap_or_default()
        }
        "anthropic" | "claude" => {
            let key = need_key("anthropic", keys)?;
            let base = base_url(cfg, "anthropic", "https://api.anthropic.com");
            ids(&get(client.get(format!("{base}/v1/models?limit=100")).header("x-api-key", &key).header("anthropic-version", "2023-06-01"), &key)?)
        }
        "ollama" => {
            let base = base_url(cfg, "ollama", "http://127.0.0.1:11434");
            let v = get(client.get(format!("{}/api/tags", base.trim_end_matches("/v1"))), "")?;
            v["models"].as_array().map(|a| a.iter().filter_map(|m| m["name"].as_str().map(str::to_string)).collect()).unwrap_or_default()
        }
        "fake" => vec!["demo".into()],
        other => {
            let (default_base, needs_key) = match other {
                "openai" => ("https://api.openai.com/v1", true),
                "openrouter" => ("https://openrouter.ai/api/v1", true),
                "lmstudio" => ("http://127.0.0.1:1234/v1", false),
                "vllm" => ("http://127.0.0.1:8000/v1", false),
                "deepseek" => ("https://api.deepseek.com/v1", true),
                "groq" => ("https://api.groq.com/openai/v1", true),
                "xai" => ("https://api.x.ai/v1", true),
                "mistral" => ("https://api.mistral.ai/v1", true),
                "openai-compatible" | "compat" => ("http://127.0.0.1:8080/v1", false),
                o => bail!("cannot list models for {o:?}"),
            };
            let key = if needs_key { Some(need_key(other, keys)?) } else { key_env(other).and_then(|e| keys(e)) };
            let mut rb = client.get(format!("{}/models", base_url(cfg, other, default_base)));
            if let Some(k) = &key {
                rb = rb.bearer_auth(k);
            }
            ids(&get(rb, key.as_deref().unwrap_or(""))?)
        }
    };
    out.sort();
    out.dedup();
    Ok(out)
}
