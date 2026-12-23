//! Requests that need no model: matched locally, run in about a millisecond,
//! zero tokens. They still go through the gate and the mode.

use crate::command::{parse_combo, Command, ScrollDir};

/// `center` is the screenshot-pixel centre of the active display.
pub fn match_instant(request: &str, center: (i32, i32)) -> Option<Vec<Command>> {
    let raw = request.trim().trim_end_matches(['.', '!', '?']).trim();
    // Strip only a leading "please " so slicing keeps character alignment intact.
    let raw_no_please = {
        let low = raw.to_ascii_lowercase();
        if low.starts_with("please ") {
            raw[7..].trim_start()
        } else if low.ends_with(" please") {
            raw[..raw.len() - 7].trim_end()
        } else {
            raw
        }
    };
    let r = raw_no_please.to_lowercase();
    let press = |combo: &str| Some(vec![Command::Press { keys: parse_combo(combo).ok()? }]);
    let (cx, cy) = center;

    // Literal "press …" / "type …".
    if let Some(rest) = r.strip_prefix("press ") {
        if let Ok(keys) = parse_combo(rest.trim()) {
            return Some(vec![Command::Press { keys }]);
        }
        return None;
    }
    if r.starts_with("type ") {
        let rest = &raw_no_please[5..];
        let text = rest.trim();
        let text = text
            .strip_prefix('"')
            .and_then(|t| t.strip_suffix('"'))
            .unwrap_or(text);
        // An unquoted request that reads like a task goes to the model.
        let looks_like_task = !rest.trim_start().starts_with('"')
            && [" in ", " into ", " in the ", " then ", " and send", " email", " message to"]
                .iter()
                .any(|w| text.to_lowercase().contains(w));
        if !text.is_empty() && !looks_like_task {
            return Some(vec![Command::Type { target: None, text: text.to_string() }]);
        }
        return None;
    }

    let scroll = |dir, n| Some(vec![Command::Scroll { x: cx, y: cy, dir, notches: n }]);
    let words: Vec<&str> = r.split_whitespace().collect();
    if words.first() == Some(&"scroll") {
        let dir = match words.get(1) {
            Some(&"up") => ScrollDir::Up,
            Some(&"down") | None => ScrollDir::Down,
            Some(&"left") => ScrollDir::Left,
            Some(&"right") => ScrollDir::Right,
            _ => return None,
        };
        let tail = words.get(2..).unwrap_or(&[]);
        let n = match tail {
            [] => 5,
            [num] if num.parse::<u8>().is_ok() => num.parse::<u8>().unwrap().clamp(1, 30),
            ["a", "lot"] | ["lots"] => 10,
            ["a", "bit"] | ["a", "little"] | ["a"] | ["little"] | ["bit"] => 2,
            _ => return None,
        };
        return scroll(dir, n);
    }

    match r.as_str() {
        "page down" => press("pagedown"),
        "page up" => press("pageup"),
        "go to top" | "top of page" | "scroll to top" => press("ctrl+home"),
        "go to bottom" | "bottom of page" | "scroll to bottom" => press("ctrl+end"),
        "next tab" => press("ctrl+tab"),
        "previous tab" | "prev tab" | "last tab" => press("ctrl+shift+tab"),
        "new tab" => press("ctrl+t"),
        "close tab" => press("ctrl+w"),
        "reopen tab" | "reopen closed tab" => press("ctrl+shift+t"),
        "new window" => press("ctrl+n"),
        "zoom in" => press("ctrl+="),
        "zoom out" => press("ctrl+-"),
        "reset zoom" | "actual size" => press("ctrl+0"),
        "copy" | "copy that" => press("ctrl+c"),
        "paste" | "paste it" => press("ctrl+v"),
        "cut" => press("ctrl+x"),
        "undo" | "undo that" => press("ctrl+z"),
        "redo" => press("ctrl+y"),
        "select all" => press("ctrl+a"),
        "save" | "save it" | "save file" => press("ctrl+s"),
        "find" | "search page" => press("ctrl+f"),
        "refresh" | "reload" | "reload page" => press("f5"),
        "go back" | "back" => press("alt+left"),
        "go forward" | "forward" => press("alt+right"),
        "minimize" | "minimise" | "minimize window" => press("win+down"),
        "maximize" | "maximise" | "maximize window" => press("win+up"),
        "snap left" => press("win+left"),
        "snap right" => press("win+right"),
        "switch window" | "switch app" | "next window" | "other window" => Some(vec![Command::Switch { name: String::new() }]),
        "show desktop" => press("win+d"),
        "task view" => press("win+tab"),
        "open start" | "start menu" => press("win"),
        "screenshot" | "snip" => press("win+shift+s"),
        "file explorer" | "open file explorer" | "open explorer" => {
            Some(vec![Command::Open { name: "File Explorer".into() }])
        }
        _ => {
            for prefix in ["switch to the ", "switch to "] {
                if let Some(rest) = r.strip_prefix(prefix) {
                    let name = rest.trim_end_matches(" window").trim_end_matches(" app").trim_end_matches(['.', '!', '?']).trim();
                    // Sites and multi-step requests go to the model.
                    if name.is_empty() || name.split_whitespace().count() > 4 || name.contains('.') || [" and ", " then ", ","].iter().any(|w| name.contains(w)) {
                        return None;
                    }
                    return Some(vec![Command::Switch { name: name.to_string() }]);
                }
            }
            for prefix in ["open the ", "open my ", "open ", "launch ", "start ", "show me my ", "show my ", "show "] {
                if let Some(rest) = r.strip_prefix(prefix) {
                    let name = rest.trim_end_matches(" folder").trim_end_matches(" app").trim();
                    // Multi-step requests ("open notepad and write…") go to the model.
                    if name.is_empty()
                        || name.split_whitespace().count() > 3
                        || [" and ", " then ", ","].iter().any(|w| name.contains(w))
                    {
                        return None;
                    }
                    // Preserve original casing from `raw_no_please` safely via char prefix match.
                    let orig_rest = raw_no_please.chars().skip(prefix.chars().count()).collect::<String>();
                    let low_orig = orig_rest.to_lowercase();
                    let cut_len = if low_orig.ends_with(" folder") {
                        orig_rest.len() - 7
                    } else if low_orig.ends_with(" app") {
                        orig_rest.len() - 4
                    } else {
                        orig_rest.len()
                    };
                    let name = orig_rest[..cut_len].trim();
                    return Some(vec![Command::Open { name: name.to_string() }]);
                }
            }
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(s: &str) -> Option<String> {
        match_instant(s, (640, 360)).map(|v| v.iter().map(|c| c.to_string()).collect::<Vec<_>>().join("; "))
    }

    #[test]
    fn matches() {
        assert_eq!(m("Scroll down").as_deref(), Some("scroll 640 360 down 5"));
        assert_eq!(m("scroll up a bit").as_deref(), Some("scroll 640 360 up 2"));
        assert_eq!(m("scroll down a lot").as_deref(), Some("scroll 640 360 down 10"));
        assert_eq!(m("please type hello").as_deref(), Some("type \"hello\""));
        assert_eq!(m("open Downloads please").as_deref(), Some("open \"Downloads\""));
        assert_eq!(m("next tab").as_deref(), Some("press ctrl+tab"));
        assert_eq!(m("Zoom in.").as_deref(), Some("press ctrl+="));
        assert_eq!(m("press ctrl+shift+t").as_deref(), Some("press ctrl+shift+t"));
        assert_eq!(m("type \"see you at 5, ok\"").as_deref(), Some("type \"see you at 5, ok\""));
        assert_eq!(m("open Downloads").as_deref(), Some("open \"Downloads\""));
        assert_eq!(m("open the Downloads folder").as_deref(), Some("open \"Downloads\""));
        assert_eq!(m("Open Visual Studio Code").as_deref(), Some("open \"Visual Studio Code\""));
    }

    #[test]
    fn leaves_tasks_to_model() {
        assert_eq!(m("open notepad and write a poem"), None);
        assert_eq!(m("type hello into the search box then press enter"), None);
        assert_eq!(m("book me a flight to Paris"), None);
        assert_eq!(m("press the blue button"), None);
    }
}
