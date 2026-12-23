//! Minimal Server-Sent Events / NDJSON readers over a blocking body.

use anyhow::{bail, Result};
use std::io::{BufRead, BufReader, Read};

/// Calls `on_event(event_name, data)` for every SSE event. Returns early when
/// the callback returns false.
pub fn read_sse<R: Read>(body: R, mut on_event: impl FnMut(&str, &str) -> Result<bool>) -> Result<()> {
    let reader = BufReader::with_capacity(16 * 1024, body);
    let mut event = String::new();
    let mut data = String::new();
    for line in reader.lines() {
        let line = line?;
        if line.is_empty() {
            if !data.is_empty() {
                let d = std::mem::take(&mut data);
                if d.trim() == "[DONE]" {
                    return Ok(());
                }
                if !on_event(&event, &d)? {
                    return Ok(());
                }
            }
            event.clear();
            continue;
        }
        if line.starts_with(':') {
            continue;
        }
        let (field, value) = line.split_once(':').unwrap_or((&line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => event = value.to_string(),
            "data" => {
                if !data.is_empty() {
                    data.push('\n');
                }
                data.push_str(value);
            }
            _ => {}
        }
    }
    // Per WHATWG SSE spec, discard an unterminated trailing event at EOF so a
    // truncated stream never executes a half-written command.
    Ok(())
}

/// One JSON object per line (Ollama).
pub fn read_ndjson<R: Read>(body: R, mut on_obj: impl FnMut(serde_json::Value) -> Result<bool>) -> Result<()> {
    let reader = BufReader::new(body);
    for line in reader.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let v: serde_json::Value = serde_json::from_str(&line)?;
        if let Some(e) = v.get("error").filter(|e| !e.is_null()) {
            bail!("{}", e.as_str().map(str::to_string).unwrap_or_else(|| e.to_string()));
        }
        if !on_obj(v)? {
            break;
        }
    }
    Ok(())
}

/// Turn a non-2xx response into a short, key-free error (bounded read).
pub fn http_error(vendor: &str, resp: reqwest::blocking::Response, secret: &str) -> anyhow::Error {
    let status = resp.status();
    let mut raw = Vec::new();
    let _ = resp.take(64 * 1024).read_to_end(&mut raw);
    let body = String::from_utf8_lossy(&raw);
    let msg = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .or_else(|| v.pointer("/0/error/message"))
                .or_else(|| v.pointer("/error"))
                .or_else(|| v.pointer("/message"))
                .map(|m| m.as_str().map(str::to_string).unwrap_or_else(|| m.to_string()))
        })
        .unwrap_or_else(|| body.chars().take(300).collect());
    anyhow::anyhow!("{vendor} HTTP {}: {}", status.as_u16(), crate::scrub(&msg, secret))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_parse() {
        let raw = "event: a\ndata: {\"x\":1}\n\n: comment\ndata: line1\ndata: line2\n\ndata: [DONE]\n\ndata: never\n\n";
        let mut got = vec![];
        read_sse(raw.as_bytes(), |e, d| {
            got.push((e.to_string(), d.to_string()));
            Ok(true)
        })
        .unwrap();
        assert_eq!(got, vec![("a".into(), "{\"x\":1}".into()), ("".into(), "line1\nline2".into())]);
    }
}
