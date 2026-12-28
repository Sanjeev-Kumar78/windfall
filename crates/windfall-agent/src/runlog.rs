//! Local JSONL run log (no telemetry): one line per command with timing.

use serde_json::json;
use std::fs::File;
use std::io::Write;
use windfall_llm::Usage;

static OWN: parking_lot::Mutex<Vec<std::path::PathBuf>> = parking_lot::Mutex::new(Vec::new());

/// Run logs this process wrote (condensed and deleted when it closes).
pub fn own_logs() -> Vec<std::path::PathBuf> {
    OWN.lock().clone()
}

/// The reason in a failed result, fit to keep: quoted text (names, typed
/// words, titles) is left out, so nothing personal stays in the logs.
pub fn why(result: &str) -> String {
    let bad = result.lines().find(|l| !l.trim().is_empty() && !l.starts_with("ok")).unwrap_or("");
    let (mut out, mut quoted) = (String::new(), false);
    for c in bad.chars() {
        if c == '"' {
            quoted = !quoted;
            if quoted {
                out.push('…');
            }
        } else if !quoted {
            out.push(c);
        }
    }
    // Unquoted typed text sits before the reason: keep the verb and the reason.
    let out = match out.split_once(": ") {
        Some((head, reason)) if head.starts_with("fail ") || head.starts_with("denied ") || head.starts_with("declined ") => {
            format!("{}: {reason}", head.split_whitespace().take(2).collect::<Vec<_>>().join(" "))
        }
        _ => out,
    };
    crate::knowledge::redact(&windfall_core::elements::sanitize(&out, 160))
}

#[cfg(test)]
mod tests {
    #[test]
    fn why_keeps_the_reason_and_drops_quoted_text() {
        assert_eq!(super::why("ok open\nfail type #4 \"my secret\": stale_target: no element #4"), "fail type: stale_target: no element #4");
        assert!(!super::why("fail switch \"Bank - Jo\": no open window matches \"Bank - Jo\"").contains("Bank"));
    }
}

pub struct RunLog {
    file: Option<File>,
}

impl RunLog {
    pub fn open(task: &str) -> RunLog {
        let dir = windfall_core::config::data_dir().join("runs");
        let _ = std::fs::create_dir_all(&dir);
        let slug: String = task.chars().filter(|c| c.is_ascii_alphanumeric() || *c == ' ').take(30).collect::<String>().trim().replace(' ', "-");
        let name = format!("{}-{}.jsonl", chrono::Local::now().format("%Y%m%d-%H%M%S"), slug);
        let path = dir.join(name);
        OWN.lock().push(path.clone());
        RunLog { file: File::create(path).ok() }
    }

    fn write(&mut self, v: serde_json::Value) {
        if let Some(f) = &mut self.file {
            let _ = writeln!(f, "{v}");
        }
    }

    pub fn note(&mut self, text: &str) {
        self.write(json!({"t": chrono::Local::now().to_rfc3339(), "note": text}));
    }

    pub fn command(&mut self, line: &str, verdict: &str, result: &str, ms: u64) {
        self.write(json!({"t": chrono::Local::now().to_rfc3339(), "line": line, "verdict": verdict, "result": result, "ms": ms}));
    }

    pub fn usage(&mut self, u: &Usage) {
        self.write(json!({
            "t": chrono::Local::now().to_rfc3339(),
            "usage": {"in": u.input_tokens, "out": u.output_tokens, "cached": u.cache_read_tokens, "first_token_ms": u.first_token_ms, "total_ms": u.total_ms}
        }));
    }
}
