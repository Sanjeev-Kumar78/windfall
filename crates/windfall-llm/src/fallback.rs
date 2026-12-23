//! A chain of planners: the configured one first, then fallbacks (other
//! connected APIs, a local Ollama model). A turn moves down the chain when a
//! provider fails *before it streamed anything* (rate limit, quota, 404 model,
//! bad key, server error, network), so no command ever runs twice. Rate limits
//! and server errors rest the provider for a while; 404 and auth errors skip it
//! for the session.

use crate::{Planner, Usage};
use anyhow::Result;
use std::time::{Duration, Instant};
use windfall_core::prompt::TurnRequest;

/// Why a provider failed, as far as falling back is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// 429, quota or resource exhausted: rest, then retry.
    RateLimited,
    /// 5xx, overloaded, timeouts, connection errors: rest briefly.
    Unavailable,
    /// 404 (unknown model), 401/403, no key: skip for this session.
    Broken,
}

impl Failure {
    fn rest(self) -> Option<Duration> {
        match self {
            Failure::RateLimited => Some(Duration::from_secs(90)),
            Failure::Unavailable => Some(Duration::from_secs(30)),
            Failure::Broken => None,
        }
    }
}

/// Extract an explicit HTTP status code (e.g. "HTTP 429", "HTTP error: 404",
/// "status 503") without ever misreading an IP address in `http://127.0.0.1`.
fn parse_http_status(s: &str) -> Option<u16> {
    for kw in ["http", "status"] {
        for (i, _) in s.match_indices(kw) {
            if i > 0 && s.as_bytes()[i - 1].is_ascii_alphanumeric() {
                continue;
            }
            let after = &s[i + kw.len()..];
            // Reject URLs like "http://" so 127.0.0.1 is never parsed as status 127.
            if after.starts_with("://") || after.starts_with("s://") {
                continue;
            }
            let mut rest = after.trim_start();
            for prefix in ["error:", "code:", "code", "error"] {
                if let Some(r) = rest.strip_prefix(prefix) {
                    rest = r.trim_start();
                }
            }
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if digits.len() == 3 {
                if let Ok(code) = digits.parse::<u16>() {
                    if (100..=599).contains(&code) {
                        return Some(code);
                    }
                }
            }
        }
    }
    None
}

/// Classify a provider error. None: not the provider's fault (e.g. a bad
/// request we built, or the user cancelled), so falling back would not help.
pub fn classify(e: &anyhow::Error) -> Option<Failure> {
    let s = format!("{e:#}").to_ascii_lowercase();
    let status = parse_http_status(&s);
    if s.contains("quota") || s.contains("exhausted") || s.contains("rate limit") || s.contains("rate_limit") {
        return Some(Failure::RateLimited);
    }
    match status {
        Some(429) => Some(Failure::RateLimited),
        Some(402 | 404 | 401 | 403) => Some(Failure::Broken),
        Some(408 | 409 | 425 | 500..=599) => Some(Failure::Unavailable),
        Some(_) => None,
        None if s.contains("no api key") => Some(Failure::Broken),
        None if ["error sending request", "connection", "timed out", "timeout", "dns", "overloaded", "unavailable"]
            .iter()
            .any(|w| s.contains(w)) =>
        {
            Some(Failure::Unavailable)
        }
        None => None,
    }
}

struct Link {
    planner: Box<dyn Planner>,
    resting_until: Option<Instant>,
    broken: bool,
}

pub struct Chain {
    links: Vec<Link>,
    current: usize,
    notice: Option<String>,
}

impl Chain {
    pub fn new(planners: Vec<Box<dyn Planner>>) -> Chain {
        Chain {
            links: planners.into_iter().map(|planner| Link { planner, resting_until: None, broken: false }).collect(),
            current: 0,
            notice: None,
        }
    }

    pub fn len(&self) -> usize {
        self.links.len()
    }

    pub fn names(&self) -> Vec<String> {
        self.links.iter().map(|l| l.planner.name()).collect()
    }

    /// Links to try this turn, best first: the primary as soon as it has rested.
    fn order(&self) -> Vec<usize> {
        let now = Instant::now();
        let ready = |l: &Link| !l.broken && l.resting_until.map(|t| t <= now).unwrap_or(true);
        let mut v: Vec<usize> = (0..self.links.len()).filter(|&i| ready(&self.links[i])).collect();
        if v.is_empty() {
            // Everything is resting: try the one that recovers first.
            if let Some(i) = (0..self.links.len()).filter(|&i| !self.links[i].broken).min_by_key(|&i| self.links[i].resting_until) {
                v.push(i);
            }
        }
        v
    }
}

impl Planner for Chain {
    fn name(&self) -> String {
        let n = self.links[self.current].planner.name();
        if self.links.len() > 1 {
            format!("{n} (+{} fallback{})", self.links.len() - 1, if self.links.len() > 2 { "s" } else { "" })
        } else {
            n
        }
    }

    fn plan(&mut self, req: &TurnRequest, on_delta: &mut dyn FnMut(&str) -> bool) -> Result<Usage> {
        let order = self.order();
        let Some(&first) = order.first() else {
            anyhow::bail!("every model failed this session: {}", self.names().join(", "));
        };
        let mut last_err = None;
        let mut notes: Vec<String> = Vec::new();
        for i in order {
            let mut streamed = false;
            let mut r = self.links[i].planner.plan(req, &mut |d| {
                streamed |= !d.is_empty();
                on_delta(d)
            });
            // A brief overload (503 "high demand") often clears in a second or two:
            // try the same model once more, skipping retry after a slow timeout.
            if let Err(e) = &r {
                let low = format!("{e:#}").to_ascii_lowercase();
                let is_timeout = low.contains("timed out") || low.contains("timeout");
                if !streamed && !is_timeout && classify(e) == Some(Failure::Unavailable) {
                    std::thread::sleep(Duration::from_millis(1500));
                    r = self.links[i].planner.plan(req, &mut |d| {
                        streamed |= !d.is_empty();
                        on_delta(d)
                    });
                }
            }
            match r {
                Ok(u) => {
                    self.links[i].resting_until = None;
                    if i != self.current || i != first {
                        notes.push(format!("using {}", self.links[i].planner.name()));
                    }
                    self.current = i;
                    if !notes.is_empty() {
                        self.notice = Some(notes.join("; "));
                    }
                    return Ok(u);
                }
                Err(e) => {
                    let kind = classify(&e);
                    // Lines already streamed may have run: never replay them elsewhere.
                    let Some(kind) = kind.filter(|_| !streamed) else { return Err(e) };
                    let name = self.links[i].planner.name();
                    match kind.rest() {
                        Some(d) => self.links[i].resting_until = Some(Instant::now() + d),
                        None => self.links[i].broken = true,
                    }
                    let why = format!("{e:#}");
                    notes.push(format!("{name} failed ({})", why.chars().take(90).collect::<String>()));
                    last_err = Some(e);
                }
            }
        }
        self.notice = Some(notes.join("; "));
        Err(last_err.unwrap_or_else(|| anyhow::anyhow!("no model available")))
    }

    fn warm(&self) {
        self.links[self.current].planner.warm();
    }

    fn preferred_long_edge(&self) -> Option<u32> {
        self.links[self.current].planner.preferred_long_edge()
    }

    fn take_notice(&mut self) -> Option<String> {
        self.notice.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;

    struct Scripted {
        name: &'static str,
        script: Vec<Result<&'static str, &'static str>>,
        calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl Planner for Scripted {
        fn name(&self) -> String {
            self.name.into()
        }
        fn plan(&mut self, _req: &TurnRequest, on_delta: &mut dyn FnMut(&str) -> bool) -> Result<Usage> {
            let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match self.script.get(n).copied().unwrap_or(Ok("done")) {
                Ok(text) => {
                    on_delta(text);
                    Ok(Usage::default())
                }
                Err(e) if e.starts_with("partial:") => {
                    on_delta("click 1 1\n");
                    Err(anyhow!("{}", &e[8..]))
                }
                Err(e) => Err(anyhow!("{e}")),
            }
        }
    }

    fn mk(name: &'static str, script: Vec<Result<&'static str, &'static str>>) -> (Box<dyn Planner>, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        (Box::new(Scripted { name, script, calls: calls.clone() }), calls)
    }

    fn run(c: &mut Chain) -> Result<String> {
        let mut out = String::new();
        c.plan(&TurnRequest { system: String::new(), messages: vec![], max_output_tokens: 0, effort: String::new() }, &mut |d| {
            out.push_str(d);
            true
        })?;
        Ok(out)
    }

    #[test]
    fn classifies_provider_errors() {
        let k = |s: &str| classify(&anyhow!("{s}"));
        assert_eq!(k("gemini HTTP 429: Resource has been exhausted"), Some(Failure::RateLimited));
        assert_eq!(k("gemini HTTP 404: models/x is not found"), Some(Failure::Broken));
        assert_eq!(k("anthropic HTTP 529: Overloaded"), Some(Failure::Unavailable));
        assert_eq!(k("no API key for openai: set OPENAI_API_KEY"), Some(Failure::Broken));
        assert_eq!(k("error sending request for url"), Some(Failure::Unavailable));
        assert_eq!(k("openai HTTP 400: bad image"), None);
        assert_eq!(k("HTTP error: 404 Not Found"), Some(Failure::Broken));
        assert_eq!(k("live closed 1011: Resource has been exhausted (e.g. check quota)."), Some(Failure::RateLimited));
        // Must never parse "127" from http://127.0.0.1 as an HTTP status code.
        assert_eq!(k("error sending request for url (http://127.0.0.1:11434/api/chat)"), Some(Failure::Unavailable));
        assert_eq!(k("request to http://127.0.0.1:11434 returned HTTP 503"), Some(Failure::Unavailable));
        assert_eq!(k("openai HTTP 402: insufficient credits"), Some(Failure::Broken));
    }

    #[test]
    fn falls_back_then_returns_to_the_primary_when_it_recovers() {
        let (a, a_calls) = mk("gemini", vec![Err("gemini HTTP 429: quota"), Ok("press #1\n")]);
        let (b, b_calls) = mk("ollama", vec![Ok("done \"local\"\n")]);
        let mut c = Chain::new(vec![a, b]);
        assert_eq!(run(&mut c).unwrap(), "done \"local\"\n");
        assert!(c.take_notice().unwrap().contains("gemini failed"));
        // Gemini rests; the next turn goes straight to Ollama.
        run(&mut c).unwrap();
        assert_eq!(a_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(b_calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        // After the rest, the primary is tried first again.
        c.links[0].resting_until = Some(Instant::now());
        assert_eq!(run(&mut c).unwrap(), "press #1\n");
    }

    #[test]
    fn never_replays_a_turn_that_already_streamed() {
        let (a, _) = mk("gemini", vec![Err("partial:gemini HTTP 503: unavailable")]);
        let (b, b_calls) = mk("ollama", vec![]);
        let mut c = Chain::new(vec![a, b]);
        assert!(run(&mut c).is_err());
        assert_eq!(b_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[test]
    fn a_404_model_is_skipped_for_the_session() {
        let (a, a_calls) = mk("gemini", vec![Err("gemini HTTP 404: not found")]);
        let (b, _) = mk("anthropic", vec![]);
        let mut c = Chain::new(vec![a, b]);
        run(&mut c).unwrap();
        run(&mut c).unwrap();
        assert_eq!(a_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
