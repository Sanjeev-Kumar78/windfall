//! Any OpenAI-compatible Chat Completions server: OpenRouter, LM Studio, vLLM,
//! DeepSeek, Groq, xAI, Mistral, llama.cpp server, …

use crate::sse::{http_error, read_sse};
use crate::{b64, Clock, Planner, Usage};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use windfall_core::prompt::{Role, TurnRequest};

#[derive(Clone)]
pub struct Compat {
    vendor: String,
    base: String,
    key: Option<String>,
    model: String,
    local: bool,
    http: reqwest::blocking::Client,
}

impl Compat {
    pub fn new(vendor: String, base: String, key: Option<String>, model: String, local: bool) -> Self {
        Self { vendor, base, key, model, local, http: crate::http() }
    }

    pub fn body(&self, req: &TurnRequest) -> Value {
        let mut messages = vec![json!({"role": "system", "content": req.system})];
        for m in &req.messages {
            match m.role {
                Role::Assistant => messages.push(json!({"role": "assistant", "content": m.text})),
                Role::User => match &m.image {
                    Some(img) => messages.push(json!({"role": "user", "content": [
                        {"type": "image_url", "image_url": {"url": format!("data:image/jpeg;base64,{}", b64(&img.jpeg))}},
                        {"type": "text", "text": m.text},
                    ]})),
                    None => messages.push(json!({"role": "user", "content": m.text})),
                },
            }
        }
        let mut body = json!({
            "model": self.model,
            "messages": messages,
            "stream": true,
            "max_tokens": req.max_output_tokens.max(256),
            "stream_options": {"include_usage": true},
        });
        if self.vendor == "openrouter" {
            body["usage"] = json!({"include": true});
        }
        body
    }
}

impl Planner for Compat {
    fn duplicate(&self) -> Option<Box<dyn Planner>> {
        Some(Box::new(self.clone()))
    }

    fn name(&self) -> String {
        format!("{}:{}", self.vendor, self.model)
    }

    fn preferred_long_edge(&self) -> Option<u32> {
        self.local.then_some(1024)
    }

    fn warm(&self) {
        let mut rb = self.http.get(format!("{}/models", self.base));
        if let Some(k) = &self.key {
            rb = rb.bearer_auth(k);
        }
        let _ = rb.send();
    }

    fn plan(&mut self, req: &TurnRequest, on_delta: &mut dyn FnMut(&str) -> bool) -> Result<Usage> {
        let mut clock = Clock::start();
        let mut rb = self.http.post(format!("{}/chat/completions", self.base)).json(&self.body(req));
        if let Some(k) = &self.key {
            rb = rb.bearer_auth(k);
        }
        if self.vendor == "openrouter" {
            rb = rb.header("X-Title", "Windfall");
        }
        let resp = rb.send().map_err(|e| {
            if self.local && e.is_connect() {
                anyhow::anyhow!("{} is not answering at {} — is the server running?", self.vendor, self.base)
            } else {
                e.into()
            }
        })?;
        let secret = self.key.clone().unwrap_or_default();
        if !resp.status().is_success() {
            return Err(http_error(&self.vendor, resp, &secret));
        }
        let mut usage = Usage::default();
        let mut err = None;
        read_sse(resp, |_, data| {
            let v: Value = serde_json::from_str(data)?;
            if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
                err = Some(e["message"].as_str().unwrap_or("stream error").to_string());
                return Ok(false);
            }
            if let Some(t) = v.pointer("/choices/0/delta/content").and_then(|t| t.as_str()) {
                if !t.is_empty() {
                    clock.mark_first();
                    if !on_delta(t) {
                        return Ok(false);
                    }
                }
            }
            if let Some(u) = v.get("usage").filter(|u| !u.is_null()) {
                usage.input_tokens = u["prompt_tokens"].as_u64().unwrap_or(usage.input_tokens);
                usage.output_tokens = u["completion_tokens"].as_u64().unwrap_or(usage.output_tokens);
                usage.cache_read_tokens = u["prompt_tokens_details"]["cached_tokens"].as_u64().unwrap_or(0);
            }
            Ok(true)
        })?;
        if let Some(e) = err {
            bail!("{}: {}", self.vendor, crate::scrub(&e, &secret));
        }
        Ok(clock.finish(usage))
    }
}
