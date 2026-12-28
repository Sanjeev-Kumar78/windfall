//! Google Gemini `streamGenerateContent` (SSE).

use crate::sse::{http_error, read_sse};
use crate::{b64, Clock, Planner, Usage};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use windfall_core::prompt::{Role, TurnRequest};

#[derive(Clone)]
pub struct Gemini {
    base: String,
    key: String,
    model: String,
    http: reqwest::blocking::Client,
    /// Send a thinking level; turned off for the session if the model refuses it.
    thinking: bool,
}

impl Gemini {
    pub fn new(base: String, key: String, model: String) -> Self {
        Self { base, key, model, http: crate::http(), thinking: true }
    }

    pub fn body(&self, req: &TurnRequest) -> Value {
        let contents: Vec<Value> = req
            .messages
            .iter()
            .map(|m| {
                let mut parts = Vec::new();
                if let Some(img) = &m.image {
                    parts.push(json!({"inline_data": {"mime_type": "image/jpeg", "data": b64(&img.jpeg)}}));
                }
                parts.push(json!({"text": m.text}));
                json!({"role": if m.role == Role::User { "user" } else { "model" }, "parts": parts})
            })
            .collect();
        json!({
            "systemInstruction": {"parts": [{"text": req.system}]},
            "contents": contents,
            "generationConfig": self.generation_config(req),
        })
    }

    /// Desktop steps need little deliberation: map Windfall's effort onto
    /// Gemini's thinking (a level on Gemini 3/4+, a budget on 2.5).
    fn generation_config(&self, req: &TurnRequest) -> Value {
        let mut g = json!({"maxOutputTokens": req.max_output_tokens.max(256)});
        if !self.thinking {
            return g;
        }
        let m = self.model.trim_start_matches("models/");
        let effort = match req.effort.as_str() {
            "high" | "xhigh" | "max" => "high",
            "medium" => "medium",
            "minimal" if !m.starts_with("gemini-2.5") => "minimal",
            _ => "low",
        };
        let mut added_thinking = false;
        if m.starts_with("gemini-2.5") {
            let budget = match effort {
                "high" => 8192,
                "medium" => 2048,
                _ => 512,
            };
            g["thinkingConfig"] = json!({"thinkingBudget": budget});
            added_thinking = true;
        } else if m.starts_with("gemini-3") || m.starts_with("gemini-4") {
            g["thinkingConfig"] = json!({"thinkingLevel": effort});
            added_thinking = true;
        }
        if added_thinking {
            // Thinking needs room on top of the answer.
            g["maxOutputTokens"] = json!(req.max_output_tokens.max(256).saturating_add(2048));
        }
        g
    }
}

impl Planner for Gemini {
    fn duplicate(&self) -> Option<Box<dyn Planner>> {
        Some(Box::new(self.clone()))
    }

    fn name(&self) -> String {
        format!("gemini:{}", self.model)
    }

    fn warm(&self) {
        let _ = self.http.get(format!("{}/models?pageSize=1", self.base)).header("x-goog-api-key", &self.key).send();
    }

    fn plan(&mut self, req: &TurnRequest, on_delta: &mut dyn FnMut(&str) -> bool) -> Result<Usage> {
        let mut clock = Clock::start();
        let model = self.model.trim_start_matches("models/");
        let send = |this: &Self| {
            this.http
                .post(format!("{}/models/{}:streamGenerateContent?alt=sse", this.base, model))
                .header("x-goog-api-key", &this.key)
                .json(&this.body(req))
                .send()
        };
        let mut resp = send(self)?;
        if resp.status().as_u16() == 400 && self.thinking {
            let body = resp.text().unwrap_or_default();
            if !body.to_ascii_lowercase().contains("think") {
                anyhow::bail!("gemini HTTP 400: {}", crate::scrub(&body.chars().take(300).collect::<String>(), &self.key));
            }
            // This model takes no thinking setting: drop it for the session.
            self.thinking = false;
            resp = send(self)?;
        }
        if !resp.status().is_success() {
            return Err(http_error("gemini", resp, &self.key));
        }
        let mut usage = Usage::default();
        let mut blocked = None;
        read_sse(resp, |_, data| {
            let v: Value = serde_json::from_str(data)?;
            if let Some(parts) = v.pointer("/candidates/0/content/parts").and_then(|p| p.as_array()) {
                for p in parts {
                    if p["thought"].as_bool() == Some(true) {
                        continue;
                    }
                    if let Some(t) = p["text"].as_str() {
                        clock.mark_first();
                        if !on_delta(t) {
                            return Ok(false);
                        }
                    }
                }
            }
            if let Some(r) = v.pointer("/promptFeedback/blockReason").and_then(|r| r.as_str()) {
                blocked = Some(r.to_string());
            }
            if let Some(u) = v.get("usageMetadata") {
                usage.input_tokens = u["promptTokenCount"].as_u64().unwrap_or(0);
                usage.output_tokens = u["candidatesTokenCount"].as_u64().unwrap_or(0)
                    .saturating_add(u["thoughtsTokenCount"].as_u64().unwrap_or(0));
                usage.cache_read_tokens = u["cachedContentTokenCount"].as_u64().unwrap_or(0);
            }
            Ok(true)
        })?;
        if let Some(r) = blocked {
            bail!("gemini blocked the request: {r}");
        }
        Ok(clock.finish(usage))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req() -> TurnRequest {
        TurnRequest { system: "s".into(), messages: vec![], max_output_tokens: 512, effort: "low".into() }
    }

    #[test]
    fn thinking_config_only_on_capable_gemini_models() {
        let g20 = Gemini::new("https://x".into(), "k".into(), "gemini-2.0-flash".into()).body(&req());
        assert!(g20["generationConfig"].get("thinkingConfig").is_none());
        assert_eq!(g20["generationConfig"]["maxOutputTokens"], 512);

        let g25 = Gemini::new("https://x".into(), "k".into(), "gemini-2.5-flash".into()).body(&req());
        assert_eq!(g25["generationConfig"]["thinkingConfig"]["thinkingBudget"], 512);

        let g3 = Gemini::new("https://x".into(), "k".into(), "gemini-3-flash".into()).body(&req());
        assert_eq!(g3["generationConfig"]["thinkingConfig"]["thinkingLevel"], "low");
        assert_eq!(g3["generationConfig"]["maxOutputTokens"], 2560);
    }
}
