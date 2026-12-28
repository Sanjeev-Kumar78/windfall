//! OpenAI Responses API, streamed.

use crate::sse::{http_error, read_sse};
use crate::{b64, Clock, Planner, Usage};
use anyhow::{bail, Result};
use serde_json::{json, Value};
use windfall_core::prompt::{Role, TurnRequest};

#[derive(Clone)]
pub struct OpenAi {
    base: String,
    key: String,
    model: String,
    http: reqwest::blocking::Client,
}

impl OpenAi {
    pub fn new(base: String, key: String, model: String) -> Self {
        Self { base, key, model, http: crate::http() }
    }

    fn reasoning(&self) -> bool {
        let m = self.model.as_str();
        if m.starts_with("omni-") || m.starts_with("o1-mini") || m.starts_with("o1-preview") {
            return false;
        }
        m.starts_with("gpt-5")
            || m.starts_with("gpt-6")
            || m.starts_with("o1")
            || m.starts_with("o3")
            || m.starts_with("o4")
    }

    pub fn body(&self, req: &TurnRequest) -> Value {
        let input: Vec<Value> = req
            .messages
            .iter()
            .map(|m| match m.role {
                Role::Assistant => json!({"role": "assistant", "content": [{"type": "output_text", "text": m.text}]}),
                Role::User => {
                    let mut c = Vec::new();
                    if let Some(img) = &m.image {
                        c.push(json!({"type": "input_image", "image_url": format!("data:image/jpeg;base64,{}", b64(&img.jpeg)), "detail": "auto"}));
                    }
                    c.push(json!({"type": "input_text", "text": m.text}));
                    json!({"role": "user", "content": c})
                }
            })
            .collect();
        let mut body = json!({
            "model": self.model,
            "instructions": req.system,
            "input": input,
            "stream": true,
            "store": false,
            "max_output_tokens": req.max_output_tokens.max(256),
        });
        if self.reasoning() && !req.effort.is_empty() {
            body["reasoning"] = json!({"effort": req.effort});
        }
        body
    }
}

impl Planner for OpenAi {
    fn duplicate(&self) -> Option<Box<dyn Planner>> {
        Some(Box::new(self.clone()))
    }

    fn name(&self) -> String {
        format!("openai:{}", self.model)
    }

    fn warm(&self) {
        let _ = self.http.get(format!("{}/models", self.base)).bearer_auth(&self.key).send();
    }

    fn plan(&mut self, req: &TurnRequest, on_delta: &mut dyn FnMut(&str) -> bool) -> Result<Usage> {
        let mut clock = Clock::start();
        let resp = self.http.post(format!("{}/responses", self.base)).bearer_auth(&self.key).json(&self.body(req)).send()?;
        if !resp.status().is_success() {
            return Err(http_error("openai", resp, &self.key));
        }
        let mut usage = Usage::default();
        let mut err = None;
        read_sse(resp, |event, data| {
            let v: Value = serde_json::from_str(data)?;
            let kind = if event.is_empty() { v["type"].as_str().unwrap_or("") } else { event };
            match kind {
                "response.output_text.delta" => {
                    if let Some(t) = v["delta"].as_str() {
                        clock.mark_first();
                        if !on_delta(t) {
                            return Ok(false);
                        }
                    }
                }
                "response.completed" | "response.incomplete" => {
                    let u = &v["response"]["usage"];
                    usage.input_tokens = u["input_tokens"].as_u64().unwrap_or(0);
                    usage.output_tokens = u["output_tokens"].as_u64().unwrap_or(0);
                    usage.cache_read_tokens = u["input_tokens_details"]["cached_tokens"].as_u64().unwrap_or(0);
                }
                "response.failed" | "error" => {
                    err = Some(
                        v.pointer("/response/error/message")
                            .or_else(|| v.pointer("/error/message"))
                            .or_else(|| v.pointer("/message"))
                            .and_then(|m| m.as_str())
                            .unwrap_or("stream error")
                            .to_string(),
                    );
                    return Ok(false);
                }
                _ => {}
            }
            Ok(true)
        })?;
        if let Some(e) = err {
            bail!("openai: {}", crate::scrub(&e, &self.key));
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
    fn reasoning_flag_excludes_non_reasoning_models() {
        assert!(OpenAi::new("https://x".into(), "k".into(), "omni-moderation-latest".into()).body(&req()).get("reasoning").is_none());
        assert!(OpenAi::new("https://x".into(), "k".into(), "o1-mini".into()).body(&req()).get("reasoning").is_none());
        assert!(OpenAi::new("https://x".into(), "k".into(), "o3".into()).body(&req()).get("reasoning").is_some());
        assert!(OpenAi::new("https://x".into(), "k".into(), "gpt-5".into()).body(&req()).get("reasoning").is_some());
    }
}
