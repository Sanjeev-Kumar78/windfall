//! Speech to text over any Whisper-compatible `/audio/transcriptions` endpoint.
//! `local:http://127.0.0.1:8178/v1` keeps voice on this PC (loopback only).

use crate::{need_key, sse::http_error, KeyLookup};
use anyhow::{bail, Result};
use reqwest::blocking::multipart;

pub fn transcribe(spec: &str, language: &str, wav: Vec<u8>, keys: KeyLookup) -> Result<String> {
    let (vendor, rest) = spec.split_once(':').unwrap_or((spec, ""));
    let (base, model, key) = match vendor {
        "openai" => ("https://api.openai.com/v1".to_string(), rest.to_string(), Some(need_key("openai", keys)?)),
        "groq" => ("https://api.groq.com/openai/v1".to_string(), rest.to_string(), Some(need_key("groq", keys)?)),
        "local" => {
            let url = rest.trim_end_matches('/').to_string();
            let parsed = reqwest::Url::parse(&url).map_err(|e| anyhow::anyhow!("invalid local speech-to-text URL: {e}"))?;
            let host_ok = parsed.scheme() == "http"
                && parsed.username().is_empty()
                && parsed.password().is_none()
                && matches!(
                    parsed.host(),
                    Some(url_host) if matches!(
                        url_host.to_string().as_str(),
                        "localhost" | "127.0.0.1" | "[::1]"
                    )
                );
            if !host_ok {
                bail!("local speech-to-text must be http:// on 127.0.0.1, ::1 or localhost with no credentials");
            }
            (url, "whisper-1".to_string(), None)
        }
        other => bail!("unknown speech-to-text vendor {other:?} (openai, groq, local)"),
    };
    let part = multipart::Part::bytes(wav).file_name("speech.wav").mime_str("audio/wav")?;
    let mut form = multipart::Form::new().text("model", model).text("response_format", "json").part("file", part);
    if !language.is_empty() {
        form = form.text("language", language.to_string());
    }
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let mut rb = client.post(format!("{base}/audio/transcriptions")).multipart(form);
    if let Some(k) = &key {
        rb = rb.bearer_auth(k);
    }
    let resp = rb.send()?;
    if !resp.status().is_success() {
        return Err(http_error(vendor, resp, key.as_deref().unwrap_or("")));
    }
    let v: serde_json::Value = resp.json()?;
    Ok(v["text"].as_str().unwrap_or("").trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_loopback_ssrf_bypasses() {
        let none = |_: &str| None;
        for bad in [
            "local:http://localhost.evil.com/v1",
            "local:http://localhost@evil.com/v1",
            "local:http://127.0.0.1.nip.io/v1",
            "local:http://127.0.0.1@evil.com/v1",
            "local:http://[::1]@evil.com/v1",
        ] {
            assert!(transcribe(bad, "", vec![0; 4], &none).is_err(), "{bad}");
        }
    }
}
