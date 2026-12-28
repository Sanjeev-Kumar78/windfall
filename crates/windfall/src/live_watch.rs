//! Notices when a Live model says it is doing something but never calls a tool
//! ("Opening Notepad for you…" and nothing opens), so Windfall can do it.
//!
//! Speech models sometimes narrate an action instead of performing it. This
//! keeps, per exchange, what the user asked, what the model said and whether a
//! tool call came. Nothing here acts: it only decides what should be run, and
//! that goes through the same tools and safety gate as the model's own calls.

use serde_json::{json, Value};
use std::time::{Duration, Instant};
use windfall_core::instant::{is_request, match_instant};

/// What to run because the model did not.
#[derive(Debug, Clone, PartialEq)]
pub enum Missed {
    /// A built-in command ("open notepad", "scroll down"): run it now.
    Instant(String),
    /// A longer request the model claimed to be doing.
    Task(String),
}

impl Missed {
    pub fn text(&self) -> &str {
        match self {
            Missed::Instant(t) | Missed::Task(t) => t,
        }
    }

    /// The tool call that does it.
    pub fn call(&self) -> (&'static str, Value) {
        match self {
            Missed::Instant(t) => ("windfall_act", json!({"lines": t})),
            Missed::Task(t) => ("windfall_run_task", json!({"task": t})),
        }
    }
}

#[derive(Default)]
pub struct Watch {
    you: String,
    said: String,
    /// A tool call came in this exchange.
    called: bool,
    you_at: Option<Instant>,
    said_at: Option<Instant>,
    done_at: Option<Instant>,
    /// Late words of an exchange that is already settled belong to it.
    settled_at: Option<Instant>,
    /// What Windfall ran itself, so a late call for the same thing is not run twice.
    ran: Option<(String, Instant)>,
}

/// The model's words claim an action (rather than ask or explain something).
fn claims(said: &str) -> bool {
    let s = said.to_lowercase().replace('\u{2019}', "'");
    [
        "opening", "launching", "starting", "closing", "switching", "scrolling", "clicking", "typing", "searching", "turning", "playing", "minimizing",
        "maximizing", "renaming", "creating", "i'm on it", "on it", "working on", "right away", "i'll ", "i will ", "i've ", "i have ", "done", "let me ",
        "sure", "okay", "got it",
    ]
    .iter()
    .any(|w| s.contains(w))
}

impl Watch {
    pub fn you(&mut self, t: &str) {
        // Transcripts can trail the exchange they belong to.
        if self.you.is_empty() && self.settled_at.is_some_and(|s| s.elapsed() < Duration::from_millis(1200)) {
            return;
        }
        self.you.push_str(t);
        self.you_at = Some(Instant::now());
        self.done_at = None;
    }

    pub fn said(&mut self, t: &str) {
        self.said.push_str(t);
        self.said_at = Some(Instant::now());
    }

    pub fn called(&mut self) {
        self.called = true;
    }

    /// The model finished its turn (models that say so).
    pub fn turn_complete(&mut self) {
        self.done_at = Some(Instant::now());
    }

    fn settle(&mut self) {
        self.you.clear();
        self.said.clear();
        self.called = false;
        self.you_at = None;
        self.said_at = None;
        self.done_at = None;
        self.settled_at = Some(Instant::now());
    }

    fn judge(&self) -> Option<Missed> {
        let you = self.you.trim();
        if self.called || you.is_empty() {
            return None;
        }
        // It asked something back: the user is being consulted, not ignored.
        if self.said.trim_end().ends_with('?') && !claims(&self.said) {
            return None;
        }
        if match_instant(you, (640, 360)).is_some() {
            return Some(Missed::Instant(you.to_string()));
        }
        (is_request(you) && claims(&self.said)).then(|| Missed::Task(you.to_string()))
    }

    /// Call often. `turns`: the model reports the end of its turn; otherwise
    /// (full duplex) a pause after both have spoken counts as the end.
    pub fn poll(&mut self, turns: bool) -> Option<Missed> {
        let over = if turns {
            // A moment for a tool call or transcript that is still on its way.
            self.done_at.is_some_and(|d| d.elapsed() > Duration::from_millis(700))
        } else {
            let quiet = |t: Option<Instant>, ms| t.is_some_and(|t| t.elapsed() > Duration::from_millis(ms));
            quiet(self.you_at, 2500) && (quiet(self.said_at, 1200) || quiet(self.you_at, 6000))
        };
        if !over {
            return None;
        }
        let m = self.judge();
        self.settle();
        if let Some(m) = &m {
            self.ran = Some((canon(m.text()), Instant::now()));
        }
        m
    }

    /// The model now calls a tool for what Windfall just ran on its own.
    pub fn is_repeat(&self, name: &str, args: &Value) -> bool {
        let Some((ran, at)) = &self.ran else { return false };
        if at.elapsed() > Duration::from_secs(8) {
            return false;
        }
        let asked = match name {
            "windfall_open" => format!("open {}", args["name"].as_str().unwrap_or("")),
            "windfall_act" => args["lines"].as_str().unwrap_or("").to_string(),
            "windfall_run_task" => args["task"].as_str().unwrap_or("").to_string(),
            _ => return false,
        };
        canon(&asked) == *ran
    }
}

/// One spelling for the same built-in command.
fn canon(t: &str) -> String {
    let t = t.trim();
    let cmds = windfall_core::instant::plain_or_line(t, (640, 360));
    match cmds {
        Some(c) => c.iter().map(|c| c.to_string()).collect::<Vec<_>>().join("; ").to_lowercase(),
        None => t.trim_end_matches(['.', '!', '?']).to_lowercase(),
    }
}

/// Said to the model (as text) when it promised something and called nothing.
pub const NUDGE: &str = "(Windfall: nothing has happened on the PC yet, because you called no tool. If the user asked for an action, call the tool now with the whole goal and do not speak first.)";

#[cfg(test)]
mod tests {
    use super::*;

    fn after(you: &str, said: &str, called: bool) -> Option<Missed> {
        let w = Watch { you: you.into(), said: said.into(), called, ..Default::default() };
        w.judge()
    }

    #[test]
    fn promised_but_not_done() {
        assert_eq!(after("Open Notepad.", "Opening Notepad for you.", false), Some(Missed::Instant("Open Notepad.".into())));
        assert_eq!(after("can you scroll down", "Sure!", false), Some(Missed::Instant("can you scroll down".into())));
        assert_eq!(
            after("Rename my Colab notebook to Lab 1", "Sure, I'll rename it now.", false),
            Some(Missed::Task("Rename my Colab notebook to Lab 1".into()))
        );
    }

    #[test]
    fn leaves_conversation_alone() {
        assert_eq!(after("Open Notepad.", "Opening Notepad.", true), None, "the model did call a tool");
        assert_eq!(after("What is on my screen?", "Let me see. It is a code editor.", false), None);
        assert_eq!(after("Rename the notebook", "What should the new name be?", false), None);
        assert_eq!(after("How do I open the task manager in Windows 11", "Sure, press ctrl shift escape.", false), None);
        assert_eq!(after("thanks, that was great", "You're welcome, I'll be here.", false), None);
    }

    #[test]
    fn a_late_call_for_the_same_thing_is_a_repeat() {
        let mut w = Watch::default();
        w.you("Open Notepad please");
        w.said("Opening Notepad");
        w.turn_complete();
        assert_eq!(w.poll(true), None, "waits for a call that may still come");
        std::thread::sleep(Duration::from_millis(720));
        assert_eq!(w.poll(true), Some(Missed::Instant("Open Notepad please".into())));
        assert!(w.is_repeat("windfall_open", &json!({"name": "notepad"})));
        assert!(w.is_repeat("windfall_act", &json!({"lines": "open \"Notepad\""})));
        assert!(!w.is_repeat("windfall_open", &json!({"name": "Paint"})));
        assert_eq!(w.poll(true), None, "only once");
    }
}
