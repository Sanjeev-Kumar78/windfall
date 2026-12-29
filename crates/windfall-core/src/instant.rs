//! Requests that need no model: matched locally, run in about a millisecond,
//! zero tokens. They still go through the gate and the mode.

use crate::command::{parse_combo, Command, ScrollDir};

/// Polite wrapping that does not change what is asked ("can you … for me").
const LEAD: &[&str] = &[
    "hey windfall", "ok windfall", "okay windfall", "windfall", "please", "can you", "could you", "would you", "will you", "i want you to", "i need you to",
    "go ahead and", "just", "now", "hey", "ok", "okay", "kindly", "i would like you to", "i'd like you to", "i would like to", "i'd like to", "i would really like you to",
    "i'd love you to", "i was wondering if you could", "i wonder if you could", "would you be so kind as to", "be so kind as to", "would you mind", "can we", "could we", "let us",
    "let's", "do me a favor and", "do me a favour and", "quickly", "ज़रा", "कृपया", "प्लीज", "zara",
];
const TAIL: &[&str] = &["please", "for me", "right now", "now", "thanks", "thank you"];

/// Drop leading polite words, keeping the request's own spelling.
pub(crate) fn strip_lead(mut s: &str) -> &str {
    'again: loop {
        s = s.trim_start_matches([',', ' ']);
        for l in LEAD {
            if let (Some(head), Some(rest)) = (s.get(..l.len()), s.get(l.len()..)) {
                if head.eq_ignore_ascii_case(l) && rest.starts_with([' ', ',']) {
                    s = rest;
                    continue 'again;
                }
            }
        }
        return s;
    }
}

pub(crate) fn strip_tail(mut s: &str) -> &str {
    'again: loop {
        s = s.trim_end_matches([',', ' ', '.', '!', '?']);
        for l in TAIL {
            if let Some(at) = s.len().checked_sub(l.len()) {
                if let (Some(rest), Some(end)) = (s.get(..at), s.get(at..)) {
                    if end.eq_ignore_ascii_case(l) && rest.ends_with([' ', ',']) {
                        s = rest;
                        continue 'again;
                    }
                }
            }
        }
        return s;
    }
}

/// "click Save", "press the Submit button": the control's name, to look up on
/// screen without a model. The caller presses it only on a single exact match.
pub fn named_press(request: &str) -> Option<String> {
    let r = strip_tail(strip_lead(request.trim()));
    let (verb, rest) = r.split_once(' ')?;
    if [" and ", " then ", ", "].iter().any(|w| rest.contains(w)) {
        return None;
    }
    if !["click", "press", "tap", "hit", "select"].iter().any(|v| verb.eq_ignore_ascii_case(v)) {
        return None;
    }
    let mut n = rest.trim();
    for lead in ["on ", "the "] {
        if n.get(..lead.len()).is_some_and(|h| h.eq_ignore_ascii_case(lead)) {
            n = n[lead.len()..].trim_start();
        }
    }
    for tail in [" button", " link", " tab", " checkbox", " menu item"] {
        if let Some(at) = n.len().checked_sub(tail.len()) {
            if n.get(at..).is_some_and(|e| e.eq_ignore_ascii_case(tail)) {
                n = &n[..at];
                break;
            }
        }
    }
    let n = n.trim().trim_matches('"').trim();
    // "the third button" says which one, not its name.
    let place = matches!(n.to_ascii_lowercase().as_str(), "first" | "second" | "third" | "fourth" | "fifth" | "last" | "next" | "previous");
    (!n.is_empty() && !(place && n.len() < rest.trim().len()) && n.split_whitespace().count() <= 6).then(|| n.to_string())
}

/// Does this sentence ask for something to be done on the PC ("rename my
/// notebook to Lab 1"), rather than ask a question or chat?
pub fn is_request(said: &str) -> bool {
    let r = strip_tail(strip_lead(said.trim())).to_lowercase();
    let first = r.split(|c: char| !c.is_alphanumeric()).next().unwrap_or("");
    const VERBS: &[&str] = &[
        "open", "launch", "start", "close", "quit", "click", "press", "tap", "type", "write", "scroll", "switch", "go", "search", "find", "play", "pause",
        "turn", "rename", "create", "make", "add", "fill", "select", "choose", "minimize", "minimise", "maximize", "maximise", "move", "copy", "paste",
        "save", "download", "sort", "set", "change", "enable", "disable", "mute", "unmute", "snap", "draw", "run", "refresh", "reload", "book",
    ];
    VERBS.contains(&first) && r.split_whitespace().count() >= 2
}

/// `text` as part of a web address.
fn url_part(text: &str) -> String {
    text.trim()
        .bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            b' ' => "+".into(),
            b => format!("%{b:02X}"),
        })
        .collect()
}

const YT: &str = "https://www.youtube.com/results?search_query=";
const GO: &str = "https://www.google.com/search?q=";

pub(crate) fn google_url(q: &str) -> String {
    format!("{GO}{}", url_part(q))
}

pub(crate) fn youtube_url(q: &str) -> String {
    format!("{YT}{}", url_part(q))
}

/// "search youtube for lofi", "play lofi on youtube", "google rust traits":
/// the results page, without a model.
fn web_search(raw: &str) -> Option<String> {
    let low = raw.to_ascii_lowercase();
    // More than one step goes to the model.
    if [" and ", " then ", ", "].iter().any(|w| low.contains(w)) {
        return None;
    }
    let cut = |pre: &str, post: &str| -> Option<String> {
        let end = low.len().checked_sub(post.len())?;
        (low.starts_with(pre) && low.ends_with(post) && end > pre.len()).then(|| raw.get(pre.len()..end).map(|s| s.trim().to_string())).flatten().filter(|s| !s.is_empty())
    };
    for (pre, post, url) in [
        ("search youtube for ", "", YT),
        ("search on youtube for ", "", YT),
        ("search for ", " on youtube", YT),
        ("search ", " on youtube", YT),
        ("play ", " on youtube", YT),
        ("search google for ", "", GO),
        ("search on google for ", "", GO),
        ("search the web for ", "", GO),
        ("search for ", " on google", GO),
        ("search ", " on google", GO),
        ("google ", "", GO),
    ] {
        if let Some(q) = cut(pre, post) {
            return Some(format!("{url}{}", url_part(&q)));
        }
    }
    None
}

fn volume(c: &str) -> Option<String> {
    let step = |a: &str| Some(a.to_string());
    match c {
        "volume up" | "turn volume up" | "turn up volume" | "increase volume" | "raise volume" | "louder" | "make louder" => return step("up"),
        "volume down" | "turn volume down" | "turn down volume" | "decrease volume" | "lower volume" | "reduce volume" | "quieter" | "make quieter" => return step("down"),
        "mute" | "mute sound" | "mute volume" | "mute audio" | "mute pc" | "mute computer" => return step("mute"),
        "unmute" | "unmute sound" | "unmute volume" | "unmute audio" | "unmute pc" | "unmute computer" => return step("unmute"),
        _ => {}
    }
    let n = ["set volume to ", "turn volume to ", "volume to ", "volume "].iter().find_map(|p| c.strip_prefix(p))?;
    let n = n.trim_end_matches("percent").trim().trim_end_matches('%').trim();
    n.parse::<u8>().ok().filter(|n| *n <= 100).map(|n| n.to_string())
}

/// "show me all opened apps", "see every open window", "open task view".
fn wants_task_view(c: &str) -> bool {
    let words: Vec<&str> = c.split_whitespace().filter(|w| !matches!(*w, "a" | "an" | "me" | "to" | "of" | "up")).collect();
    let Some((verb, rest)) = words.split_first() else { return false };
    if matches!(words.as_slice(), ["task", "view"] | ["open" | "show" | "switch" | "go" | "launch" | "start", "task", "view"]) {
        return true;
    }
    if !matches!(*verb, "show" | "see" | "view" | "display" | "list" | "all") {
        return false;
    }
    let rest = if *verb == "all" { &words[..] } else { rest };
    let which = |w: &str| matches!(w, "all" | "every" | "open" | "opened" | "running" | "active");
    let what = |w: &str| matches!(w, "app" | "apps" | "application" | "applications" | "window" | "windows" | "program" | "programs");
    // Nothing else may be asked: "show all apps in settings" is another request.
    rest.iter().any(|w| which(w)) && rest.last().is_some_and(|w| what(w) || matches!(*w, "open" | "opened" | "running")) && rest.iter().any(|w| what(w))
        && rest.iter().all(|w| which(w) || what(w) || matches!(*w, "currently" | "are" | "is" | "i" | "have" | "and"))
}

/// Windows' virtual desktops: "new desktop", "next desktop", "close this desktop".
fn desktop_keys(c: &str) -> Option<&'static str> {
    let is_virtual = c.contains("virtual desktop");
    let words = c.split_whitespace().filter(|w| !matches!(*w, "a" | "an" | "me" | "to" | "virtual" | "another")).collect::<Vec<_>>().join(" ");
    Some(match words.as_str() {
        "new desktop" | "create new desktop" | "create desktop" | "make new desktop" | "add new desktop" | "add desktop" | "open new desktop" => "win+ctrl+d",
        "next desktop" | "go next desktop" | "switch next desktop" | "move next desktop" | "switch desktop" | "switch desktops" | "desktop right" | "right desktop" => "win+ctrl+right",
        "previous desktop" | "prev desktop" | "go previous desktop" | "switch previous desktop" | "move previous desktop" | "go back previous desktop" | "desktop left" | "left desktop" => "win+ctrl+left",
        "close desktop" => "win+ctrl+f4",
        // Without "virtual" this could mean the files on the desktop.
        "remove desktop" | "delete desktop" if is_virtual => "win+ctrl+f4",
        _ => return None,
    })
}

/// One line from a client: plain words ("open notepad please") or a command
/// line (`open "Notepad"`). Plain words after open/launch/start are read as
/// speech first, so "please" or "app" never becomes part of the name.
pub fn plain_or_line(line: &str, center: (i32, i32)) -> Option<Vec<Command>> {
    let verb = line.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    if matches!(verb.as_str(), "open" | "launch" | "start" | "run") && !line.contains('"') {
        if let Some(c) = plain(line, center) {
            return Some(c);
        }
    }
    match crate::parse_line(line)? {
        Command::Unknown { .. } => plain(line, center),
        c => Some(vec![c]),
    }
}

/// A plain phrase from a client: fixed phrases, then Windfall's own model. A
/// command line with a mistake in it ("box 10 20 30") is not a phrase.
pub fn plain(line: &str, center: (i32, i32)) -> Option<Vec<Command>> {
    match_instant(line, center).or_else(|| {
        let numbers = line.split_whitespace().filter(|w| w.starts_with(|c: char| c.is_ascii_digit() || c == '-')).count();
        (numbers < 2).then(|| crate::intent::understand(line, center)).flatten()
    })
}

/// `center` is the screenshot-pixel centre of the active display.
pub fn match_instant(request: &str, center: (i32, i32)) -> Option<Vec<Command>> {
    let lead = strip_lead(request.trim());
    // Typed text keeps its own words: only a closing "please" is dropped.
    let raw_no_please = if lead.get(..5).is_some_and(|h| h.eq_ignore_ascii_case("type ")) {
        let t = lead.trim_end_matches(['.', '!', '?']).trim();
        match t.len().checked_sub(7).and_then(|at| Some((t.get(..at)?, t.get(at..)?))) {
            Some((head, tail)) if tail.eq_ignore_ascii_case(" please") => head.trim_end(),
            _ => t,
        }
    } else {
        strip_tail(lead)
    };
    let r = raw_no_please.to_lowercase();
    // The same request without words that only point at what is in front.
    let c = r.split_whitespace().filter(|w| !matches!(*w, "the" | "this" | "that" | "current" | "my" | "it")).collect::<Vec<_>>().join(" ");
    let press = |combo: &str| Some(vec![Command::Press { keys: parse_combo(combo).ok()? }]);
    let window = |action: &str| Some(vec![Command::Window { action: action.into() }]);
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
        let rest = rest.strip_prefix("in ").or(rest.strip_prefix("out ")).unwrap_or(rest);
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

    if let Some(url) = web_search(raw_no_please) {
        return Some(vec![Command::Open { name: url }]);
    }

    let scroll = |dir, n| Some(vec![Command::Scroll { x: cx, y: cy, dir, notches: n }]);
    let mut words: Vec<&str> = c.split_whitespace().collect();
    if words.first() == Some(&"scroll") && words.get(1) != Some(&"to") {
        // "scroll down the page", "scroll down more", "scroll a bit".
        while words.len() > 1 && matches!(words.last(), Some(&"page" | &"more" | &"times")) {
            words.pop();
        }
        if words.get(1) == Some(&"a") {
            words.insert(1, "down");
        }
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

    if let Some(action) = volume(&c) {
        return Some(vec![Command::Volume { action }]);
    }
    if wants_task_view(&c) {
        return press("win+tab");
    }
    if let Some(keys) = desktop_keys(&c) {
        return press(keys);
    }
    match c.as_str() {
        "page down" => press("pagedown"),
        "page up" => press("pageup"),
        "go to top" | "top of page" | "scroll to top" => press("ctrl+home"),
        "go to bottom" | "bottom of page" | "scroll to bottom" => press("ctrl+end"),
        "next tab" => press("ctrl+tab"),
        "previous tab" | "prev tab" | "last tab" => press("ctrl+shift+tab"),
        "new tab" | "open new tab" | "open a new tab" => press("ctrl+t"),
        "close tab" => press("ctrl+w"),
        "reopen tab" | "reopen closed tab" => press("ctrl+shift+t"),
        "new window" | "open new window" | "open a new window" => press("ctrl+n"),
        "zoom in" => press("ctrl+="),
        "zoom out" => press("ctrl+-"),
        "reset zoom" | "actual size" => press("ctrl+0"),
        "copy" => press("ctrl+c"),
        "paste" => press("ctrl+v"),
        "cut" => press("ctrl+x"),
        "undo" => press("ctrl+z"),
        "redo" => press("ctrl+y"),
        "select all" => press("ctrl+a"),
        "save" | "save file" => press("ctrl+s"),
        "find" | "search page" => press("ctrl+f"),
        "refresh" | "refresh page" | "reload" | "reload page" => press("f5"),
        "go back" | "back" => press("alt+left"),
        "go forward" | "forward" => press("alt+right"),
        "minimize" | "minimise" | "minimize window" | "minimise window" | "minimize app" | "minimise app" => window("minimize"),
        "maximize" | "maximise" | "maximize window" | "maximise window" | "maximize app" | "maximise app" => window("maximize"),
        "restore window" => window("restore"),
        "close window" | "close app" => window("close"),
        "snap left" | "snap window left" => window("snap:left"),
        "snap right" | "snap window right" => window("snap:right"),
        "play music" | "pause music" | "play song" | "pause song" | "play video" | "pause video" => press("playpause"),
        "next song" | "next track" | "skip song" => press("nexttrack"),
        "previous song" | "previous track" | "last song" => press("prevtrack"),
        "switch window" | "switch app" | "next window" | "other window" => Some(vec![Command::Switch { name: String::new() }]),
        "show desktop" => press("win+d"),
        "open start" | "start menu" => press("win"),
        "screenshot" | "snip" => press("win+shift+s"),
        "file explorer" | "open file explorer" | "open explorer" => {
            Some(vec![Command::Open { name: "File Explorer".into() }])
        }
        _ => {
            // "minimize chrome": that window, without bringing it forward first.
            for (verb, action) in [("minimize ", "minimize"), ("minimise ", "minimize"), ("maximize ", "maximize"), ("maximise ", "maximize")] {
                if let Some(name) = c.strip_prefix(verb) {
                    let name = name.trim_end_matches(" window").trim_end_matches(" app").trim();
                    if name.is_empty() || name.split_whitespace().count() > 3 || [" and ", " then ", ","].iter().any(|w| name.contains(w)) {
                        return None;
                    }
                    return Some(vec![Command::Switch { name: name.to_string() }, Command::Window { action: action.into() }]);
                }
            }
            // "close notepad window": the word window or app is needed, so "close the
            // dialog" and the like still go to the model. The app may ask to save.
            if let Some(name) = c.strip_prefix("close ").and_then(|n| n.strip_suffix(" window").or_else(|| n.strip_suffix(" app"))) {
                let vague = ["all", "every", "other", "and", "then", "except"];
                if name.split_whitespace().count() <= 3 && !name.contains(',') && !name.split_whitespace().any(|w| vague.contains(&w)) {
                    return Some(vec![Command::Switch { name: name.to_string() }, Command::Window { action: "close".into() }]);
                }
                return None;
            }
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
    fn plain_lines_from_clients() {
        let p = |s: &str| plain_or_line(s, (640, 360)).map(|v| v.iter().map(|c| c.to_string()).collect::<Vec<_>>().join("; "));
        assert_eq!(p("make it a bit louder").as_deref(), Some("volume up"));
        assert_eq!(p("open notepad and type hello").as_deref(), Some("open \"notepad\"; type \"hello\""));
        assert_eq!(p("open \"Notepad\"").as_deref(), Some("open \"Notepad\""));
        assert_eq!(p("press ctrl+t").as_deref(), Some("press ctrl+t"));
        for s in ["box 10 20 30", "drag 10 20 30", "clik 412 80", "delete the file", "frobnicate"] {
            assert_eq!(p(s), None, "{s}");
        }
    }

    #[test]
    fn matches_everyday_wording() {
        for (say, want) in [
            ("Can you scroll down please?", "scroll 640 360 down 5"),
            ("scroll down the page", "scroll 640 360 down 5"),
            ("scroll a bit", "scroll 640 360 down 2"),
            ("Hey Windfall, minimize this window", "window minimize"),
            ("minimize it", "window minimize"),
            ("close this window", "window close"),
            ("close the tab", "press ctrl+w"),
            ("please open a new tab for me", "press ctrl+t"),
            ("scroll to the top", "press ctrl+home"),
            ("minimize chrome", "switch \"chrome\"; window minimize"),
            ("close the notepad window", "switch \"notepad\"; window close"),
            ("mute", "volume mute"),
            ("turn the volume up", "volume up"),
            ("set the volume to 40%", "volume 40"),
            ("volume 25 percent", "volume 25"),
            ("next song", "press nexttrack"),
            ("could you open Spotify now", "open \"Spotify\""),
        ] {
            assert_eq!(m(say).as_deref(), Some(want), "{say}");
        }
        // Typed text keeps its own words.
        assert_eq!(m("type do it now").as_deref(), Some("type \"do it now\""));
    }

    #[test]
    fn task_view_and_desktops() {
        for say in [
            "show me all opened apps", "Show me all the open apps please", "show all open windows", "show all apps", "can you show me my running apps",
            "see every open window", "list all running programs", "show me the apps I have open", "show all windows", "all open apps", "open task view", "task view",
        ] {
            assert_eq!(m(say).as_deref(), Some("press win+tab"), "{say}");
        }
        for (say, want) in [
            ("create a new desktop", "press ctrl+win+d"),
            ("new virtual desktop", "press ctrl+win+d"),
            ("switch to the next desktop", "press ctrl+win+right"),
            ("go to the previous desktop", "press ctrl+win+left"),
            ("close this desktop", "press ctrl+win+f4"),
            ("delete this virtual desktop", "press ctrl+win+f4"),
            ("show desktop", "press win+d"),
            ("open Desktop", "open \"Desktop\""),
        ] {
            assert_eq!(m(say).as_deref(), Some(want), "{say}");
        }
        for say in ["show all apps in settings", "close all open windows", "delete desktop", "what apps are open", "show me all open tabs", "close all desktops", "show all open apps and close chrome"] {
            assert!(!m(say).unwrap_or_default().contains("win+"), "{say}");
        }
    }

    #[test]
    fn plain_words_and_command_lines() {
        let p = |s: &str| plain_or_line(s, (640, 360)).map(|v| v.iter().map(|c| c.to_string()).collect::<Vec<_>>().join("; "));
        assert_eq!(p("Open Notepad please.").as_deref(), Some("open \"Notepad\""));
        assert_eq!(p("open \"Notepad please\"").as_deref(), Some("open \"Notepad please\""));
        assert_eq!(p("type #4 \"hi\"").as_deref(), Some("type #4 \"hi\""));
        assert_eq!(p("scroll down").as_deref(), Some("scroll 640 360 down 5"));
        assert_eq!(p("what a day"), None);
    }

    #[test]
    fn web_searches() {
        assert_eq!(m("search YouTube for lo-fi beats & rain").as_deref(), Some("open \"https://www.youtube.com/results?search_query=lo-fi+beats+%26+rain\""));
        assert_eq!(m("play Daft Punk on youtube").as_deref(), Some("open \"https://www.youtube.com/results?search_query=Daft+Punk\""));
        assert_eq!(m("google rust traits").as_deref(), Some("open \"https://www.google.com/search?q=rust+traits\""));
        assert_eq!(m("search google for flights and book one"), None);
        assert_eq!(m("open google chrome").as_deref(), Some("open \"google chrome\""));
    }

    #[test]
    fn requests_and_talk() {
        assert!(is_request("Can you rename my notebook to Lab 1?"));
        assert!(!is_request("What does this error mean?"));
        assert!(!is_request("how do I open settings"));
        assert!(!is_request("thanks"));
    }

    #[test]
    fn named_controls() {
        let n = |s: &str| named_press(s);
        assert_eq!(n("click Save").as_deref(), Some("Save"));
        assert_eq!(n("please press the Submit button").as_deref(), Some("Submit"));
        assert_eq!(n("click on the \"Sign in\" link").as_deref(), Some("Sign in"));
        assert_eq!(n("open Save"), None);
        assert_eq!(n("click"), None);
    }

    #[test]
    fn leaves_tasks_to_model() {
        assert_eq!(m("set volume to 400"), None);
        assert_eq!(m("close every other window"), None);
        assert_eq!(m("close the dialog"), None);
        assert_eq!(m("close all my tabs except the first"), None);
        assert_eq!(m("minimize chrome and open word"), None);
        assert_eq!(m("open notepad and write a poem"), None);
        assert_eq!(m("type hello into the search box then press enter"), None);
        assert_eq!(m("book me a flight to Paris"), None);
        assert_eq!(m("press the blue button"), None);
    }
}
