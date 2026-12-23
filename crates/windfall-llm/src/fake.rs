//! `fake:demo` — scripted, offline, no key. Useful for trying the app and for tests.
//! `fake:echo` replies with the lines given after "Task: " (for tests).

use crate::{Clock, Planner, Usage};
use anyhow::Result;
use windfall_core::prompt::TurnRequest;

pub struct Fake {
    script: String,
    turn: usize,
}

impl Fake {
    pub fn new(script: &str) -> Self {
        Self { script: if script.is_empty() { "demo".into() } else { script.to_string() }, turn: 0 }
    }
}

impl Planner for Fake {
    fn name(&self) -> String {
        format!("fake:{}", self.script)
    }

    fn plan(&mut self, req: &TurnRequest, on_delta: &mut dyn FnMut(&str) -> bool) -> Result<Usage> {
        let clock = Clock::start();
        self.turn += 1;
        let last = req.messages.last().map(|m| m.text.as_str()).unwrap_or("");
        let text = match self.script.as_str() {
            "echo" => {
                let task = last.lines().next().unwrap_or("").trim_start_matches("Task: ");
                task.replace(" ; ", "\n") + "\n"
            }
            _ => match self.turn {
                1 => "say \"Demo: I will open Notepad and type a greeting.\"\nopen \"Notepad\"\nwait 800\n".to_string(),
                2 => {
                    // Prefer an element if the table has an edit field.
                    let id = last
                        .lines()
                        .find(|l| l.starts_with('#') && (l.contains(" edit ") || l.contains(" doc ")))
                        .and_then(|l| l[1..].split_whitespace().next().map(str::to_string));
                    match id {
                        Some(n) => format!("type #{n} \"Hello from Windfall!\"\n"),
                        None => "type \"Hello from Windfall!\"\n".to_string(),
                    }
                }
                _ => "done \"Opened Notepad and typed a greeting (demo).\"\n".to_string(),
            },
        };
        // Stream it in small chunks like a real model.
        for chunk in text.as_bytes().chunks(7) {
            if !on_delta(std::str::from_utf8(chunk).unwrap_or("")) {
                break;
            }
        }
        Ok(clock.finish(Usage { output_tokens: (text.len() / 4) as u64, ..Default::default() }))
    }
}
