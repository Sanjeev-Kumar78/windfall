//! Ollama native chat API: NDJSON stream, `keep_alive` keeps the model loaded,
//! `num_ctx` sets the context window (the OpenAI-compatible endpoint cannot).

use crate::sse::{http_error, read_ndjson};
use crate::{b64, Clock, Planner, Usage};
use anyhow::Result;
use serde_json::{json, Value};
use windfall_core::prompt::{Role, TurnRequest};

#[derive(Clone)]
pub struct Ollama {
    base: String,
    model: String,
    num_ctx: u32,
    http: reqwest::blocking::Client,
}

impl Ollama {
    pub fn new(base: String, model: String, num_ctx: u32) -> Self {
        let base = base.trim_end_matches("/v1").to_string();
        Self { base, model, num_ctx, http: crate::http() }
    }

    pub fn body(&self, req: &TurnRequest, stream: bool) -> Value {
        let mut messages = vec![json!({"role": "system", "content": req.system})];
        for m in &req.messages {
            let role = if m.role == Role::User { "user" } else { "assistant" };
            let mut msg = json!({"role": role, "content": m.text});
            if let Some(img) = &m.image {
                msg["images"] = json!([b64(&img.jpeg)]);
            }
            messages.push(msg);
        }
        json!({
            "model": self.model,
            "messages": messages,
            "stream": stream,
            "keep_alive": "30m",
            "think": false,
            "options": {"num_ctx": self.num_ctx, "num_predict": req.max_output_tokens, "temperature": 0.2},
        })
    }
}

/// The best installed model of a running local Ollama, for fallback: vision
/// models first. None if Ollama is not running (checked in under half a second).
pub fn local_model(base: &str) -> Option<String> {
    let base = base.trim_end_matches('/').trim_end_matches("/v1");
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(std::time::Duration::from_millis(400))
        .timeout(std::time::Duration::from_millis(1500))
        .build()
        .ok()?;
    let v: Value = client.get(format!("{base}/api/tags")).send().ok()?.json().ok()?;
    let names: Vec<String> = v["models"].as_array()?.iter().filter_map(|m| m["name"].as_str().map(str::to_string)).collect();
    pick_model(&names)
}

/// Vision-capable families first (Windfall sends screenshots), then any model.
pub fn pick_model(names: &[String]) -> Option<String> {
    const VISION: [&str; 8] = ["qwen3-vl", "qwen2.5vl", "gemma3", "llama3.2-vision", "llava", "minicpm-v", "mistral-small3", "vl"];
    VISION
        .iter()
        .find_map(|v| names.iter().find(|n| n.to_ascii_lowercase().contains(v)))
        .or_else(|| names.iter().find(|n| !n.contains("embed")))
        .cloned()
}

impl Planner for Ollama {
    fn duplicate(&self) -> Option<Box<dyn Planner>> {
        Some(Box::new(self.clone()))
    }

    fn name(&self) -> String {
        format!("ollama:{}", self.model)
    }

    fn preferred_long_edge(&self) -> Option<u32> {
        Some(1024)
    }

    /// Load the model into memory with the same num_ctx as real turns so the
    /// first chat turn does not trigger an unload/reload.
    fn warm(&self) {
        let _ = self
            .http
            .post(format!("{}/api/generate", self.base))
            .json(&json!({"model": self.model, "keep_alive": "30m", "options": {"num_ctx": self.num_ctx}}))
            .send();
    }

    fn plan(&mut self, req: &TurnRequest, on_delta: &mut dyn FnMut(&str) -> bool) -> Result<Usage> {
        let mut clock = Clock::start();
        let resp = self
            .http
            .post(format!("{}/api/chat", self.base))
            .json(&self.body(req, true))
            .send()
            .map_err(|e| {
                if e.is_connect() {
                    anyhow::anyhow!("Ollama is not answering at {} — start it with `ollama serve`", self.base)
                } else {
                    e.into()
                }
            })?;
        if !resp.status().is_success() {
            return Err(http_error("ollama", resp, ""));
        }
        let mut usage = Usage::default();
        read_ndjson(resp, |v| {
            if let Some(t) = v.pointer("/message/content").and_then(|t| t.as_str()) {
                if !t.is_empty() {
                    clock.mark_first();
                    if !on_delta(t) {
                        return Ok(false);
                    }
                }
            }
            if v["done"].as_bool() == Some(true) {
                usage.input_tokens = v["prompt_eval_count"].as_u64().unwrap_or(0);
                usage.output_tokens = v["eval_count"].as_u64().unwrap_or(0);
            }
            Ok(true)
        })?;
        Ok(clock.finish(usage))
    }
}

#[cfg(test)]
mod pick_tests {
    #[test]
    fn prefers_vision_models() {
        let n = |v: &[&str]| super::pick_model(&v.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(n(&["llama3.1:8b", "nomic-embed-text", "gemma3:12b"]).as_deref(), Some("gemma3:12b"));
        assert_eq!(n(&["nomic-embed-text", "llama3.1:8b"]).as_deref(), Some("llama3.1:8b"));
        assert_eq!(n(&[]), None);
    }
}
