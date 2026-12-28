//! Anthropic Messages API, streamed (raw HTTP: Rust has no official SDK).
//!
//! History is sent inside one user message as text, so no assistant/thinking
//! blocks are ever replayed. The static system prompt carries `cache_control`.

use crate::sse::{http_error, read_sse};
use crate::{b64, Clock, Planner, Usage};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use windfall_core::prompt::{Role, TurnRequest};

#[derive(Clone)]
pub struct Anthropic {
    base: String,
    key: String,
    model: String,
    http: reqwest::blocking::Client,
}

impl Anthropic {
    pub fn new(base: String, key: String, model: String) -> Self {
        Self { base, key, model, http: crate::http() }
    }

    /// Models from the Claude 5 / Fable families take `effort` and server-side fallbacks.
    fn modern(&self) -> bool {
        let m = self.model.as_str();
        ["claude-opus-5", "claude-sonnet-5", "claude-haiku-5", "claude-fable", "claude-mythos", "claude-opus-4-7", "claude-opus-4-8"]
            .iter()
            .any(|p| m.starts_with(p))
    }

    fn fallback_ok(&self) -> bool {
        let m = self.model.as_str();
        ["claude-opus-5-5", "claude-opus-5", "claude-sonnet-5-5", "claude-fable-5-1", "claude-fable-5-2"].contains(&m)
    }

    pub fn body(&self, req: &TurnRequest) -> Value {
        // Flatten history: earlier turns as text, then the current turn.
        let mut history = String::new();
        let n = req.messages.len();
        for m in &req.messages[..n.saturating_sub(1)] {
            match m.role {
                Role::User => history.push_str(&m.text),
                Role::Assistant => {
                    history.push_str("\nYou wrote:\n");
                    history.push_str(&m.text);
                }
            }
            history.push('\n');
        }
        let mut content = Vec::new();
        if !history.is_empty() {
            content.push(json!({"type": "text", "text": format!("Earlier turns:\n{history}")}));
        }
        if let Some(last) = req.messages.last() {
            if let Some(img) = &last.image {
                content.push(json!({
                    "type": "image",
                    "source": {"type": "base64", "media_type": "image/jpeg", "data": b64(&img.jpeg)}
                }));
            }
            content.push(json!({"type": "text", "text": last.text}));
        }
        let mut body = json!({
            "model": self.model,
            "max_tokens": req.max_output_tokens.max(256),
            "stream": true,
            "system": [{"type": "text", "text": req.system, "cache_control": {"type": "ephemeral"}}],
            "messages": [{"role": "user", "content": content}],
        });
        if self.modern() && !req.effort.is_empty() {
            body["output_config"] = json!({"effort": req.effort});
        }
        if self.fallback_ok() {
            body["fallbacks"] = json!("default");
        }
        body
    }
}

impl Planner for Anthropic {
    fn duplicate(&self) -> Option<Box<dyn Planner>> {
        Some(Box::new(self.clone()))
    }

    fn name(&self) -> String {
        format!("anthropic:{}", self.model)
    }

    fn warm(&self) {
        let base = self.base.trim_end_matches("/v1");
        let _ = self.http.get(format!("{base}/v1/models?limit=1")).header("x-api-key", &self.key).header("anthropic-version", "2023-06-01").send();
    }

    fn plan(&mut self, req: &TurnRequest, on_delta: &mut dyn FnMut(&str) -> bool) -> Result<Usage> {
        let mut clock = Clock::start();
        let base = self.base.trim_end_matches("/v1");
        let mut rb = self
            .http
            .post(format!("{base}/v1/messages"))
            .header("x-api-key", &self.key)
            .header("anthropic-version", "2023-06-01")
            .header("content-type", "application/json");
        if self.fallback_ok() {
            rb = rb.header("anthropic-beta", "server-side-fallback-2026-07-01");
        }
        let resp = rb.json(&self.body(req)).send()?;
        if !resp.status().is_success() {
            return Err(http_error("anthropic", resp, &self.key));
        }
        let mut usage = Usage::default();
        let mut stop_reason = String::new();
        let mut err: Option<String> = None;
        read_sse(resp, |event, data| {
            let v: Value = serde_json::from_str(data)?;
            match event {
                "message_start" => {
                    let u = &v["message"]["usage"];
                    usage.input_tokens = u["input_tokens"].as_u64().unwrap_or(0);
                    usage.cache_read_tokens = u["cache_read_input_tokens"].as_u64().unwrap_or(0);
                }
                "content_block_delta" => {
                    if v["delta"]["type"] == "text_delta" {
                        if let Some(t) = v["delta"]["text"].as_str() {
                            clock.mark_first();
                            if !on_delta(t) {
                                return Ok(false);
                            }
                        }
                    }
                }
                "message_delta" => {
                    if let Some(o) = v["usage"]["output_tokens"].as_u64() {
                        usage.output_tokens = o;
                    }
                    if let Some(s) = v["delta"]["stop_reason"].as_str() {
                        stop_reason = s.to_string();
                    }
                }
                "error" => {
                    let kind = v["error"]["type"].as_str().unwrap_or("");
                    let msg = v["error"]["message"].as_str().unwrap_or("stream error");
                    err = Some(if kind.is_empty() { msg.to_string() } else { format!("{kind}: {msg}") });
                    return Ok(false);
                }
                _ => {}
            }
            Ok(true)
        })?;
        if let Some(e) = err {
            bail!("anthropic: {}", crate::scrub(&e, &self.key));
        }
        if stop_reason == "refusal" {
            bail!("the model declined this request");
        }
        Ok(clock.finish(usage))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windfall_core::prompt::{Image, Msg};

    #[test]
    fn body_shape() {
        let a = Anthropic::new("https://x".into(), "k".into(), "claude-opus-5-5".into());
        let req = TurnRequest {
            system: "sys".into(),
            messages: vec![
                Msg { role: Role::User, text: "[turn 1]".into(), image: None },
                Msg { role: Role::Assistant, text: "click 1 2".into(), image: None },
                Msg { role: Role::User, text: "now".into(), image: Some(Image { jpeg: vec![1, 2, 3], width: 1, height: 1 }) },
            ],
            max_output_tokens: 1000,
            effort: "low".into(),
        };
        let b = a.body(&req);
        assert_eq!(b["messages"].as_array().unwrap().len(), 1);
        let c = b["messages"][0]["content"].as_array().unwrap();
        assert_eq!(c.len(), 3);
        assert_eq!(c[1]["type"], "image");
        assert_eq!(b["system"][0]["cache_control"]["type"], "ephemeral");
        assert_eq!(b["output_config"]["effort"], "low");
        assert_eq!(b["fallbacks"], "default");
        assert!(b.get("thinking").is_none());
        assert!(b.get("temperature").is_none());
    }
}
