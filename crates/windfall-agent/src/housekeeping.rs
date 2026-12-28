//! Keep disk use flat. Screenshots, audio and the panel's chat are never
//! written to disk (only `observe --save` writes a picture, to a path you
//! pick). What accumulates are per-task run logs, the MCP audit log and the
//! decision stats. At the start and end of every Windfall session:
//!
//! - each finished run log (untouched for 2 minutes) is condensed into one
//!   line of `insights.jsonl` (outcome, turns, tokens, failures, slowest
//!   step: what helps improve Windfall), then deleted;
//! - the MCP audit log keeps `retention.audit_days` (default 30);
//! - insights and decision stats keep their newest lines (caps below).
//!
//! Lessons, recipes and app maps are what Windfall learned and are kept;
//! `windfall learned --forget` removes them.

use serde_json::{json, Value};
use std::path::Path;
use std::time::{Duration, SystemTime};
use windfall_core::config::data_dir;

const INSIGHTS_MAX: usize = 2000;
const DECIDE_MAX: usize = 5000;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Swept {
    pub logs_condensed: usize,
    pub bytes_freed: u64,
}

/// Condense one run log into an insight line (None for an empty log).
pub fn condense(name: &str, body: &str) -> Option<Value> {
    let lines: Vec<Value> = body.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    if lines.is_empty() {
        return None;
    }
    let (mut task, mut done, mut turns) = (String::new(), None, None);
    let (mut tin, mut tout, mut cached) = (0u64, 0u64, 0u64);
    let (mut cmds, mut fails, mut denied, mut confirms) = (0u32, 0u32, 0u32, 0u32);
    let mut why: Vec<String> = Vec::new();
    let (mut slowest, mut slowest_ms) = (String::new(), 0u64);
    for v in &lines {
        if let Some(n) = v["note"].as_str() {
            if let Some(rest) = n.strip_prefix("task ") {
                task = rest.split(" mode ").next().unwrap_or("").trim_matches('"').to_string();
            }
            if let Some(rest) = n.strip_prefix("end ") {
                for kv in rest.split_whitespace() {
                    match kv.split_once('=') {
                        Some(("done", x)) => done = Some(x == "true"),
                        Some(("turns", x)) => turns = x.parse::<u32>().ok(),
                        _ => {}
                    }
                }
            }
        }
        if let Some(u) = v.get("usage") {
            tin += u["in"].as_u64().unwrap_or(0);
            tout += u["out"].as_u64().unwrap_or(0);
            cached += u["cached"].as_u64().unwrap_or(0);
        }
        if let Some(line) = v["line"].as_str() {
            cmds += 1;
            let r = v["result"].as_str().unwrap_or("");
            let verdict = v["verdict"].as_str().unwrap_or("");
            if verdict.starts_with("deny") {
                denied += 1;
            } else if verdict.starts_with("confirm") {
                confirms += 1;
            }
            if !r.starts_with("ok") {
                fails += 1;
                if why.len() < 3 {
                    why.push(crate::runlog::why(r));
                }
            }
            let ms = v["ms"].as_u64().unwrap_or(0);
            if ms > slowest_ms {
                slowest_ms = ms;
                // Keep the verb only: no typed text or names leave the log.
                slowest = line.split_whitespace().next().unwrap_or("").to_string();
            }
        }
    }
    let when = name.get(..15).unwrap_or("").to_string();
    Some(json!({
        "when": when,
        // The task's first three words only (its kind), never the whole message.
        "task": task.split_whitespace().take(3).collect::<Vec<_>>().join(" "),
        "done": done, "turns": turns, "commands": cmds, "failed": fails, "why": why, "denied": denied, "confirmed": confirms,
        "tokens_in": tin, "tokens_out": tout, "cached": cached, "slowest": slowest, "slowest_ms": slowest_ms,
    }))
}

fn keep_last_lines(path: &Path, max: usize) -> u64 {
    let Ok(body) = std::fs::read_to_string(path) else { return 0 };
    let lines: Vec<&str> = body.lines().collect();
    if lines.len() <= max {
        return 0;
    }
    let kept = lines[lines.len() - max..].join("\n") + "\n";
    let freed = body.len().saturating_sub(kept.len()) as u64;
    let _ = std::fs::write(path, kept);
    freed
}

/// Drop audit lines older than `days`. "t" is Unix seconds (the MCP audit)
/// or RFC 3339.
fn trim_audit(path: &Path, days: u32) -> u64 {
    let Ok(body) = std::fs::read_to_string(path) else { return 0 };
    let cutoff = chrono::Local::now().timestamp() - days as i64 * 86_400;
    let when = |v: &Value| -> Option<i64> {
        let t = v["t"].as_str()?;
        t.parse::<i64>().ok().or_else(|| chrono::DateTime::parse_from_rfc3339(t).ok().map(|d| d.timestamp()))
    };
    let kept: Vec<&str> = body
        .lines()
        .filter(|l| serde_json::from_str::<Value>(l).ok().and_then(|v| when(&v)).map(|t| t >= cutoff).unwrap_or(true))
        .collect();
    let out = if kept.is_empty() { String::new() } else { kept.join("\n") + "\n" };
    let freed = body.len().saturating_sub(out.len()) as u64;
    if freed > 0 {
        let _ = std::fs::write(path, out);
    }
    freed
}

/// Run the sweep in `dir` (normally the data folder).
pub fn sweep_in(dir: &Path, keep_run_logs: bool, audit_days: u32, own: &[std::path::PathBuf]) -> Swept {
    let mut s = Swept::default();
    let runs = dir.join("runs");
    let mut insights = Vec::new();
    if !keep_run_logs {
        if let Ok(rd) = std::fs::read_dir(&runs) {
            for e in rd.flatten() {
                let p = e.path();
                if p.extension().and_then(|x| x.to_str()) != Some("jsonl") || p.file_name().and_then(|n| n.to_str()) == Some("mcp-audit.jsonl") {
                    continue;
                }
                // Logs still being written (this or another running Windfall) wait.
                let idle = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| SystemTime::now().duration_since(t).ok()).unwrap_or_default();
                // This session's own logs are finished when it closes.
                if idle < Duration::from_secs(120) && !own.contains(&p) {
                    continue;
                }
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("").to_string();
                let body = std::fs::read_to_string(&p).unwrap_or_default();
                let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                // Only record the condensed insight after deleting the raw log succeeds,
                // so a locked log never produces duplicate insights across sweeps.
                if std::fs::remove_file(&p).is_ok() {
                    if let Some(v) = condense(&name, &body) {
                        insights.push(v.to_string());
                    }
                    s.logs_condensed += 1;
                    s.bytes_freed += size;
                }
            }
        }
    }
    if !insights.is_empty() {
        use std::io::Write;
        let _ = std::fs::create_dir_all(dir);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("insights.jsonl")) {
            for l in &insights {
                let _ = writeln!(f, "{l}");
            }
        }
    }
    s.bytes_freed += keep_last_lines(&dir.join("insights.jsonl"), INSIGHTS_MAX);
    s.bytes_freed += keep_last_lines(&dir.join("decide-stats.jsonl"), DECIDE_MAX);
    s.bytes_freed += trim_audit(&runs.join("mcp-audit.jsonl"), audit_days.max(1));
    s
}

/// The sweep for this PC's data folder, per config. `closing`: this session
/// is ending, so its own logs are condensed too.
pub fn sweep(cfg: &windfall_core::Config, closing: bool) -> Swept {
    let own = if closing { crate::runlog::own_logs() } else { Vec::new() };
    sweep_in(&data_dir(), cfg.retention.keep_run_logs, cfg.retention.audit_days, &own)
}

/// What the insights say, for `windfall learned`.
pub fn insights_summary() -> Option<String> {
    let rows: Vec<Value> = std::fs::read_to_string(data_dir().join("insights.jsonl"))
        .ok()?
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .filter(|v: &Value| v["turns"].is_number())
        .collect();
    if rows.is_empty() {
        return None;
    }
    let n = rows.len() as f64;
    let done = rows.iter().filter(|v| v["done"].as_bool() == Some(true)).count() as f64;
    let avg = |k: &str| rows.iter().map(|v| v[k].as_f64().unwrap_or(0.0)).sum::<f64>() / n;
    Some(format!(
        "{} tasks · {:.0}% finished · {:.1} turns and {:.0} input tokens on average · {:.1} failed steps per task",
        rows.len(),
        100.0 * done / n,
        avg("turns"),
        avg("tokens_in"),
        avg("failed")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn condenses_and_deletes_old_logs_but_keeps_learning() {
        let dir = std::env::temp_dir().join(format!("wf-house-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("runs")).unwrap();
        let log = dir.join("runs").join("20261216-101010-open-notepad.jsonl");
        std::fs::write(
            &log,
            [
                r#"{"t":"2026-12-16T10:10:10+05:30","note":"task \"open notepad and type my secret plan for tomorrow\" mode background planner x"}"#,
                r#"{"t":"2026-12-16T10:10:11+05:30","line":"open \"Notepad\"","verdict":"allow","result":"ok open","ms":900}"#,
                r#"{"t":"2026-12-16T10:10:12+05:30","line":"type #3 \"secret plan\"","verdict":"allow","result":"fail type #3 \"secret plan\": gone","ms":40}"#,
                r#"{"t":"2026-12-16T10:10:13+05:30","usage":{"in":1200,"out":40,"cached":800}}"#,
                r#"{"t":"2026-12-16T10:10:14+05:30","note":"end done=true turns=2 in=1200 out=40 cached=800"}"#,
            ]
            .join("\n"),
        )
        .unwrap();
        // Make it look finished.
        let old = SystemTime::now() - Duration::from_secs(600);
        std::fs::File::options().write(true).open(&log).unwrap().set_modified(old).unwrap();
        std::fs::write(dir.join("lessons.jsonl"), "{}\n").unwrap();
        let fresh = dir.join("runs").join("20261216-111111-running.jsonl");
        std::fs::write(&fresh, "{}\n").unwrap();

        let s = sweep_in(&dir, false, 30, &[]);
        assert_eq!(s.logs_condensed, 1);
        assert!(!log.exists());
        assert!(fresh.exists(), "a log still being written is kept");
        assert!(dir.join("lessons.jsonl").exists(), "lessons are kept");
        let ins = std::fs::read_to_string(dir.join("insights.jsonl")).unwrap();
        let v: Value = serde_json::from_str(ins.lines().next().unwrap()).unwrap();
        assert_eq!(v["done"], true);
        assert_eq!(v["turns"], 2);
        assert_eq!(v["failed"], 1);
        assert_eq!(v["why"][0], "fail type: gone");
        assert_eq!(v["slowest"], "open");
        assert!(!ins.contains("secret"), "typed text is not kept: {ins}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
