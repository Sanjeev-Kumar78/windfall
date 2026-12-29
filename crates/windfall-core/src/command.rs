//! The line grammar the planner writes. See docs/04-COMMANDS.md.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

impl Button {
    pub fn as_str(self) -> &'static str {
        match self {
            Button::Left => "left",
            Button::Right => "right",
            Button::Middle => "middle",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollDir {
    Up,
    Down,
    Left,
    Right,
}

/// A key name normalised to Windfall's canonical spelling.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key(pub String);

impl Key {
    pub const MODIFIERS: [&'static str; 4] = ["ctrl", "alt", "shift", "win"];

    pub fn parse(raw: &str) -> Option<Key> {
        let k = raw.trim().to_ascii_lowercase();
        if k.is_empty() {
            return None;
        }
        let canon = match k.as_str() {
            "control" | "ctl" | "lctrl" | "rctrl" => "ctrl",
            "option" | "opt" | "menu_alt" | "lalt" | "ralt" | "altgr" => "alt",
            "cmd" | "command" | "super" | "meta" | "windows" | "lwin" | "rwin" => "win",
            "lshift" | "rshift" => "shift",
            "return" | "ret" => "enter",
            "escape" => "esc",
            "del" | "forwarddelete" => "delete",
            "bksp" | "back" => "backspace",
            "ins" => "insert",
            "pgup" | "page_up" => "pageup",
            "pgdn" | "page_down" | "pagedn" => "pagedown",
            "arrowup" => "up",
            "arrowdown" => "down",
            "arrowleft" => "left",
            "arrowright" => "right",
            "spacebar" => "space",
            "apps" | "context" | "contextmenu" => "menu",
            "prtsc" | "printscr" | "print" => "printscreen",
            "plus" | "+" => "=",
            "minus" => "-",
            "backtick" | "backquote" | "grave" | "tilde" => "`",
            other => other,
        };
        if Self::is_known(canon) {
            Some(Key(canon.to_string()))
        } else {
            None
        }
    }

    fn is_known(k: &str) -> bool {
        const NAMED: &[&str] = &[
            "ctrl", "alt", "shift", "win", "enter", "tab", "esc", "space", "backspace", "delete",
            "insert", "home", "end", "pageup", "pagedown", "up", "down", "left", "right",
            "capslock", "printscreen", "menu", "numlock", "scrolllock", "pause", "volumeup",
            "volumedown", "volumemute", "playpause", "nexttrack", "prevtrack",
        ];
        if NAMED.contains(&k) {
            return true;
        }
        if let Some(n) = k.strip_prefix('f') {
            if let Ok(n) = n.parse::<u8>() {
                return (1..=24).contains(&n);
            }
        }
        let mut chars = k.chars();
        matches!((chars.next(), chars.next()), (Some(c), None) if c.is_ascii_graphic())
    }

    pub fn is_modifier(&self) -> bool {
        Self::MODIFIERS.contains(&self.0.as_str())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Where a pointer action lands: pixels in the turn's screenshot, or an element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Point(i32, i32),
    Element(u32),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Click { at: Target, button: Button, count: u8 },
    Move { x: i32, y: i32 },
    Drag { x1: i32, y1: i32, x2: i32, y2: i32 },
    Scroll { x: i32, y: i32, dir: ScrollDir, notches: u8 },
    Type { target: Option<u32>, text: String },
    Press { keys: Vec<Key> },
    PressElement { id: u32 },
    Focus { id: u32 },
    Hold { key: Key },
    Release { key: Option<Key> },
    Wait { ms: u32 },
    Open { name: String },
    Reveal { path: String },
    /// Give a file to the app's open file picker (an upload or attachment).
    Attach { path: String },
    /// minimize | maximize | restore | close the target app's window.
    Window { action: String },
    /// Bring another window to the front (by app or title); empty = the next window.
    Switch { name: String },
    /// The PC's sound: up | down | mute | unmute | 0-100.
    Volume { action: String },
    Monitor { index: u32 },
    Inspect { x: i32, y: i32, w: i32, h: i32 },
    Say { text: String },
    Answer { text: String },
    Note { text: String },
    Done { summary: String },
    Point { at: Target, label: String },
    Box { x: i32, y: i32, w: i32, h: i32, label: String },
    Arrow { x1: i32, y1: i32, x2: i32, y2: i32, label: String },
    /// A true circle: around an element, or centred on a point with radius `r`.
    Circle { at: Target, r: Option<i32>, label: String },
    Ellipse { x: i32, y: i32, w: i32, h: i32, label: String },
    /// A freehand stroke through the points, drawn as a smooth curve.
    Draw { points: Vec<(i32, i32)>, label: String },
    Clear,
    Unknown { line: String, why: String },
}

impl Command {
    /// Does this command post input or change app state?
    pub fn acts(&self) -> bool {
        matches!(
            self,
            Command::Click { .. }
                | Command::Move { .. }
                | Command::Drag { .. }
                | Command::Scroll { .. }
                | Command::Type { .. }
                | Command::Press { .. }
                | Command::PressElement { .. }
                | Command::Focus { .. }
                | Command::Hold { .. }
                | Command::Release { .. }
                | Command::Open { .. }
                | Command::Reveal { .. }
                | Command::Attach { .. }
                | Command::Window { .. }
                | Command::Switch { .. }
                | Command::Volume { .. }
        )
    }

    /// Commands that only draw on the overlay or talk to the user.
    pub fn is_guide(&self) -> bool {
        matches!(
            self,
            Command::Point { .. }
                | Command::Box { .. }
                | Command::Arrow { .. }
                | Command::Circle { .. }
                | Command::Ellipse { .. }
                | Command::Draw { .. }
                | Command::Clear
        )
    }

    pub fn verb(&self) -> &'static str {
        match self {
            Command::Click { count: 2, button: Button::Left, .. } => "double",
            Command::Click { button: Button::Right, .. } => "right",
            Command::Click { .. } => "click",
            Command::Move { .. } => "move",
            Command::Drag { .. } => "drag",
            Command::Scroll { .. } => "scroll",
            Command::Type { .. } => "type",
            Command::Press { .. } | Command::PressElement { .. } => "press",
            Command::Focus { .. } => "focus",
            Command::Hold { .. } => "hold",
            Command::Release { .. } => "release",
            Command::Wait { .. } => "wait",
            Command::Open { .. } => "open",
            Command::Reveal { .. } => "reveal",
            Command::Attach { .. } => "attach",
            Command::Window { .. } => "window",
            Command::Switch { .. } => "switch",
            Command::Volume { .. } => "volume",
            Command::Monitor { .. } => "monitor",
            Command::Inspect { .. } => "inspect",
            Command::Say { .. } => "say",
            Command::Answer { .. } => "answer",
            Command::Note { .. } => "note",
            Command::Done { .. } => "done",
            Command::Point { .. } => "point",
            Command::Box { .. } => "box",
            Command::Arrow { .. } => "arrow",
            Command::Circle { .. } => "circle",
            Command::Ellipse { .. } => "ellipse",
            Command::Draw { .. } => "draw",
            Command::Clear => "clear",
            Command::Unknown { .. } => "unknown",
        }
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let t = |t: &Target| match t {
            Target::Point(x, y) => format!("{x} {y}"),
            Target::Element(n) => format!("#{n}"),
        };
        match self {
            Command::Click { at, button, count } => {
                if *count == 2 && *button == Button::Left {
                    write!(f, "double {}", t(at))
                } else if *button == Button::Right && *count == 1 {
                    write!(f, "right {}", t(at))
                } else {
                    write!(f, "click {}", t(at))?;
                    if *button != Button::Left {
                        write!(f, " {}", button.as_str())?;
                    }
                    if *count > 1 {
                        write!(f, " x{count}")?;
                    }
                    Ok(())
                }
            }
            Command::Move { x, y } => write!(f, "move {x} {y}"),
            Command::Drag { x1, y1, x2, y2 } => write!(f, "drag {x1} {y1} {x2} {y2}"),
            Command::Scroll { x, y, dir, notches } => {
                let d = match dir {
                    ScrollDir::Up => "up",
                    ScrollDir::Down => "down",
                    ScrollDir::Left => "left",
                    ScrollDir::Right => "right",
                };
                write!(f, "scroll {x} {y} {d} {notches}")
            }
            Command::Type { target: Some(n), text } => write!(f, "type #{n} {}", quote(text)),
            Command::Type { target: None, text } => write!(f, "type {}", quote(text)),
            Command::Press { keys } => {
                let s: Vec<&str> = keys.iter().map(|k| k.as_str()).collect();
                write!(f, "press {}", s.join("+"))
            }
            Command::PressElement { id } => write!(f, "press #{id}"),
            Command::Focus { id } => write!(f, "focus #{id}"),
            Command::Hold { key } => write!(f, "hold {key}"),
            Command::Release { key: Some(k) } => write!(f, "release {k}"),
            Command::Release { key: None } => write!(f, "release all"),
            Command::Wait { ms } => write!(f, "wait {ms}"),
            Command::Open { name } => write!(f, "open {}", quote(name)),
            Command::Reveal { path } => write!(f, "reveal {}", quote(path)),
            Command::Attach { path } => write!(f, "attach {}", quote(path)),
            Command::Window { action } => match action.split_once(':') {
                Some((k, v)) => write!(f, "window {k} {v}"),
                None => write!(f, "window {action}"),
            },
            Command::Switch { name } if name.is_empty() => write!(f, "switch"),
            Command::Switch { name } => write!(f, "switch {}", quote(name)),
            Command::Volume { action } => write!(f, "volume {action}"),
            Command::Monitor { index } => write!(f, "monitor {index}"),
            Command::Inspect { x, y, w, h } => write!(f, "inspect {x} {y} {w} {h}"),
            Command::Say { text } => write!(f, "say {}", quote(text)),
            Command::Answer { text } => write!(f, "answer {}", quote(text)),
            Command::Note { text } => write!(f, "note {}", quote(text)),
            Command::Done { summary } => write!(f, "done {}", quote(summary)),
            Command::Point { at, label } => write!(f, "point {} {}", t(at), quote(label)),
            Command::Box { x, y, w, h, label } => write!(f, "box {x} {y} {w} {h} {}", quote(label)),
            Command::Arrow { x1, y1, x2, y2, label } => {
                write!(f, "arrow {x1} {y1} {x2} {y2} {}", quote(label))
            }
            Command::Circle { at, r: Some(r), label } => write!(f, "circle {} {r} {}", t(at), quote(label)),
            Command::Circle { at, r: None, label } => write!(f, "circle {} {}", t(at), quote(label)),
            Command::Ellipse { x, y, w, h, label } => write!(f, "ellipse {x} {y} {w} {h} {}", quote(label)),
            Command::Draw { points, label } => {
                let pts: Vec<String> = points.iter().map(|(x, y)| format!("{x} {y}")).collect();
                write!(f, "draw {} {}", pts.join(" "), quote(label))
            }
            Command::Clear => write!(f, "clear"),
            Command::Unknown { line, .. } => write!(f, "{line}"),
        }
    }
}

pub fn quote(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ---------------------------------------------------------------- tokenizer

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Word(String),
    Str(String),
}

fn tokenize(line: &str) -> Result<Vec<Tok>, String> {
    let mut toks = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        if c == '"' || c == '\'' || c == '\u{201c}' || c == '\u{2018}' {
            let close = match c {
                '\u{201c}' => '\u{201d}',
                '\u{2018}' => '\u{2019}',
                other => other,
            };
            chars.next();
            let mut s = String::new();
            let mut closed = false;
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    match chars.next() {
                        Some('n') => s.push('\n'),
                        Some('t') => s.push('\t'),
                        Some('r') => {}
                        Some(o) if o == '"' || o == '\\' || o == '\'' || o == close => s.push(o),
                        // Not an escape: keep the backslash (Windows paths).
                        Some(o) => {
                            s.push('\\');
                            s.push(o);
                        }
                        None => break,
                    }
                } else if ch == close || (close == '\u{201d}' && ch == '"') {
                    closed = true;
                    break;
                } else {
                    s.push(ch);
                }
            }
            if !closed {
                return Err("unterminated string".into());
            }
            toks.push(Tok::Str(s));
        } else {
            let mut w = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() {
                    break;
                }
                w.push(ch);
                chars.next();
            }
            toks.push(Tok::Word(w));
        }
    }
    Ok(toks)
}

/// Strip the decoration models like to add: bullets, numbering, backticks.
fn clean(line: &str) -> Option<&str> {
    let mut s = line.trim();
    if s.is_empty() || s.starts_with("```") || s.starts_with("~~~") {
        return None;
    }
    for prefix in ["- ", "* ", "• ", "> "] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim_start();
        }
    }
    // "1. click" / "1) click"
    let digits = s.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits > 0 && digits < 3 {
        let rest = &s[digits..];
        if let Some(r) = rest.strip_prefix(". ").or_else(|| rest.strip_prefix(") ")) {
            s = r.trim_start();
        }
    }
    // Quotes come in pairs. A lone one at the end may be the key: "press ctrl+`".
    while s.len() > 2 && s.starts_with('`') && s.ends_with('`') {
        s = s[1..s.len() - 1].trim();
    }
    s = s.trim_start_matches('`').trim_start();
    if !(s.ends_with("+`") || s.ends_with(" `")) {
        s = s.trim_end_matches('`').trim_end();
    }
    if s.is_empty() || s.starts_with("//") || s.starts_with("# ") || s.starts_with("##") {
        return None;
    }
    Some(s)
}

fn int(t: Option<&Tok>) -> Result<i32, String> {
    match t {
        Some(Tok::Word(w)) => {
            let w = w.trim_end_matches([',', ';']).trim_start_matches('(').trim_end_matches(')');
            let v = w.parse::<f64>().map_err(|_| format!("expected a number, got {w:?}"))?;
            if !v.is_finite() {
                return Err(format!("expected a finite number, got {w:?}"));
            }
            Ok(v.round().clamp(i32::MIN as f64, i32::MAX as f64) as i32)
        }
        _ => Err("expected a number".into()),
    }
}

fn elem(t: Option<&Tok>) -> Option<u32> {
    match t {
        Some(Tok::Word(w)) => w.strip_prefix('#').and_then(|n| n.parse().ok()),
        _ => None,
    }
}

fn string(t: Option<&Tok>) -> Result<String, String> {
    match t {
        Some(Tok::Str(s)) => Ok(s.clone()),
        Some(Tok::Word(w)) => Ok(w.clone()),
        None => Err("expected text".into()),
    }
}

/// Text that follows the verb: a quoted string, or the raw remainder of the line.
fn rest_text(toks: &[Tok], line: &str, verb_words: usize) -> Result<String, String> {
    match toks.get(verb_words) {
        Some(Tok::Str(s)) if toks.len() == verb_words + 1 => Ok(s.clone()),
        Some(_) => {
            // Unquoted: take the raw text after the verb words.
            let mut rest = line.trim();
            for _ in 0..verb_words {
                rest = rest.split_once(char::is_whitespace).map(|x| x.1).unwrap_or("").trim_start();
            }
            Ok(rest.to_string())
        }
        None => Err("expected text".into()),
    }
}

/// The argument of `open` / `reveal`, read literally so Windows paths keep
/// their backslashes (`C:\temp` must not become a tab). A doubled `\\` (how
/// Windfall itself writes paths) reads as one, and `\"` reads as `"`.
fn path_text(line: &str) -> Result<String, String> {
    let rest = line.trim().split_once(char::is_whitespace).map(|x| x.1).unwrap_or("").trim();
    let inner = match rest.chars().next() {
        Some(q @ ('"' | '\'' | '\u{201c}' | '\u{2018}')) => {
            let close = match q {
                '\u{201c}' => '\u{201d}',
                '\u{2018}' => '\u{2019}',
                c => c,
            };
            let body = &rest[q.len_utf8()..];
            // Find the matching closing quote left-to-right, skipping escaped quotes.
            let mut end = None;
            let mut iter = body.char_indices().peekable();
            while let Some((idx, ch)) = iter.next() {
                if ch == '\\' {
                    if let Some(&(_, next)) = iter.peek() {
                        if next == '\\' || next == close || next == '"' {
                            iter.next();
                            continue;
                        }
                    }
                }
                if ch == close || (q == '\u{201c}' && ch == '"') {
                    end = Some((idx, ch.len_utf8()));
                    break;
                }
            }
            let (end_idx, qlen) = end.ok_or("unterminated string")?;
            let trailing = body[end_idx + qlen..].trim();
            if !trailing.is_empty() {
                return Err(format!("unexpected text after path: {trailing}"));
            }
            &body[..end_idx]
        }
        _ => rest,
    };
    // Unescape left-to-right so `\\\"` becomes `\"`, not `"`.
    let mut s = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.peek().copied() {
                Some('\\') => {
                    chars.next();
                    s.push('\\');
                    continue;
                }
                Some('"') => {
                    chars.next();
                    s.push('"');
                    continue;
                }
                _ => {}
            }
        }
        s.push(ch);
    }
    let s = s.trim();
    if s.is_empty() {
        return Err("expected a name or path".into());
    }
    if s.chars().any(|c| c == '\0' || c.is_control()) {
        return Err("path contains invalid control characters".into());
    }
    Ok(s.to_string())
}

fn label_at(toks: &[Tok], i: usize) -> String {
    match toks.get(i) {
        Some(Tok::Str(s)) => s.clone(),
        Some(Tok::Word(_)) => toks[i..]
            .iter()
            .map(|t| match t {
                Tok::Word(w) | Tok::Str(w) => w.as_str(),
            })
            .collect::<Vec<_>>()
            .join(" "),
        None => String::new(),
    }
}

fn target(toks: &[Tok], i: usize) -> Result<(Target, usize), String> {
    if let Some(n) = elem(toks.get(i)) {
        return Ok((Target::Element(n), i + 1));
    }
    let x = int(toks.get(i))?;
    let y = int(toks.get(i + 1))?;
    Ok((Target::Point(x, y), i + 2))
}

/// Parse one line. Returns `None` for blank/decoration lines.
pub fn parse_line(raw: &str) -> Option<Command> {
    let line = clean(raw)?;
    Some(match parse_inner(line) {
        Ok(c) => c,
        Err(why) => Command::Unknown { line: line.to_string(), why },
    })
}

fn parse_inner(line: &str) -> Result<Command, String> {
    let mut toks = tokenize(line)?;
    // Models also write points as "210,323": two numbers in one word.
    let mut i = 1;
    while i < toks.len() {
        let pair = match &toks[i] {
            Tok::Word(w) => w.trim_matches(['(', ')']).split_once(',').and_then(|(a, b)| {
                (a.parse::<f64>().is_ok() && b.parse::<f64>().is_ok()).then(|| (a.to_string(), b.to_string()))
            }),
            _ => None,
        };
        if let Some((a, b)) = pair {
            toks.splice(i..=i, [Tok::Word(a), Tok::Word(b)]);
        }
        i += 1;
    }
    let verb = match toks.first() {
        Some(Tok::Word(w)) => w.to_ascii_lowercase().trim_end_matches(':').to_string(),
        _ => return Err("no command word".into()),
    };
    let t = |i: usize| toks.get(i);
    let cmd = match verb.as_str() {
        "click" | "tap" | "left_click" => {
            let (at, mut i) = target(&toks, 1)?;
            let mut button = Button::Left;
            let mut count = 1u8;
            while let Some(Tok::Word(w)) = t(i) {
                match w.to_ascii_lowercase().as_str() {
                    "left" => button = Button::Left,
                    "right" => button = Button::Right,
                    "middle" => button = Button::Middle,
                    "double" => count = 2,
                    "triple" => count = 3,
                    s if s.starts_with('x') => {
                        count = s[1..].parse::<u8>().map_err(|_| "bad count")?.clamp(1, 3)
                    }
                    other => return Err(format!("unexpected {other:?}")),
                }
                i += 1;
            }
            Command::Click { at, button, count }
        }
        "double" | "doubleclick" | "double_click" | "dblclick" => {
            let (at, _) = target(&toks, 1)?;
            Command::Click { at, button: Button::Left, count: 2 }
        }
        "right" | "rightclick" | "right_click" => {
            let (at, _) = target(&toks, 1)?;
            Command::Click { at, button: Button::Right, count: 1 }
        }
        "move" | "hover" | "mouse_move" => {
            Command::Move { x: int(t(1))?, y: int(t(2))? }
        }
        "drag" => Command::Drag { x1: int(t(1))?, y1: int(t(2))?, x2: int(t(3))?, y2: int(t(4))? },
        "scroll" => {
            let x = int(t(1))?;
            let y = int(t(2))?;
            let (dir, notches) = match t(3) {
                Some(Tok::Word(w)) => match w.to_ascii_lowercase().as_str() {
                    "up" => (ScrollDir::Up, None),
                    "down" => (ScrollDir::Down, None),
                    "left" => (ScrollDir::Left, None),
                    "right" => (ScrollDir::Right, None),
                    _ => {
                        // Legacy form: scroll X Y DX DY (pixels). ~100 px per notch.
                        let dx = int(t(3))?;
                        let dy = int(t(4)).unwrap_or(0);
                        let (dir, px) = if dy.abs() >= dx.abs() {
                            (if dy >= 0 { ScrollDir::Down } else { ScrollDir::Up }, dy.abs())
                        } else {
                            (if dx >= 0 { ScrollDir::Right } else { ScrollDir::Left }, dx.abs())
                        };
                        (dir, Some(((px + 50) / 100).clamp(1, 30) as u8))
                    }
                },
                _ => (ScrollDir::Down, None),
            };
            let notches = match notches {
                Some(n) => n,
                None => match t(4) {
                    Some(_) => int(t(4))?.clamp(1, 30) as u8,
                    None => 3,
                },
            };
            Command::Scroll { x, y, dir, notches }
        }
        "type" | "write" | "input" => {
            if let Some(n) = elem(t(1)) {
                Command::Type { target: Some(n), text: rest_text(&toks, line, 2)? }
            } else {
                Command::Type { target: None, text: rest_text(&toks, line, 1)? }
            }
        }
        "press" | "key" | "keys" | "hotkey" | "shortcut" => {
            if let Some(n) = elem(t(1)) {
                Command::PressElement { id: n }
            } else {
                let combo = match t(1) {
                    Some(Tok::Word(w)) | Some(Tok::Str(w)) => w.clone(),
                    None => return Err("press needs a key".into()),
                };
                Command::Press { keys: parse_combo(&combo)? }
            }
        }
        "invoke" => Command::PressElement { id: elem(t(1)).ok_or("invoke needs #N")? },
        "focus" => Command::Focus { id: elem(t(1)).ok_or("focus needs #N")? },
        "hold" => Command::Hold { key: one_key(t(1))? },
        "release" => match t(1) {
            Some(Tok::Word(w)) if w.eq_ignore_ascii_case("all") => Command::Release { key: None },
            None => Command::Release { key: None },
            other => Command::Release { key: Some(one_key(other)?) },
        },
        "wait" | "sleep" => {
            let ms = match t(1) {
                Some(Tok::Word(w)) if w.ends_with('s') && !w.ends_with("ms") => {
                    (w.trim_end_matches('s').parse::<f64>().map_err(|_| "bad wait")? * 1000.0) as i64
                }
                _ => int(t(1))?.into(),
            };
            Command::Wait { ms: ms.clamp(0, 10_000) as u32 }
        }
        "open" | "launch" | "start" | "run" => Command::Open { name: path_text(line)? },
        "attach" | "upload" => Command::Attach { path: path_text(line)? },
        "reveal" | "show_file" => Command::Reveal { path: path_text(line)? },
        "window" => {
            let a = string(t(1)).map_err(|_| "window needs minimize, maximize, restore, close, monitor N or snap left|right|top|bottom|center".to_string())?.to_ascii_lowercase();
            let action = match a.as_str() {
                "minimize" | "minimise" | "min" | "hide" => "minimize".to_string(),
                "maximize" | "maximise" | "max" | "fullscreen" => "maximize".to_string(),
                "restore" | "unmaximize" | "normal" | "show" => "restore".to_string(),
                "close" | "quit" | "exit" => "close".to_string(),
                "monitor" | "display" | "screen" | "move" => {
                    let n = int(t(2)).map_err(|_| "window monitor needs a display number >= 1".to_string())?;
                    if n < 1 {
                        return Err("window monitor needs a display number >= 1".into());
                    }
                    format!("monitor:{n}")
                }
                "snap" => {
                    let side = string(t(2)).map_err(|_| "window snap needs left, right, top, bottom, center, tl, tr, bl or br".to_string())?.to_ascii_lowercase();
                    if !matches!(side.as_str(), "left" | "right" | "top" | "bottom" | "center" | "tl" | "tr" | "bl" | "br") {
                        return Err(format!("unknown snap side {side:?}: left, right, top, bottom, center, tl, tr, bl or br"));
                    }
                    format!("snap:{side}")
                }
                other => return Err(format!("unknown window action {other:?}: minimize, maximize, restore, close, monitor N or snap <side>")),
            };
            Command::Window { action }
        }
        "switch" | "goto" | "activate" | "focus_window" => {
            let n = if toks.len() > 1 { path_text(line)? } else { String::new() };
            let n = n.trim();
            let n = n.strip_prefix("to ").map(|r| r.trim().trim_matches('"')).unwrap_or(n);
            Command::Switch { name: n.to_string() }
        }
        "volume" => {
            let a = string(t(1)).map_err(|_| "volume needs up, down, mute, unmute or 0-100".to_string())?.to_ascii_lowercase();
            let a = a.trim_end_matches('%').to_string();
            if !matches!(a.as_str(), "up" | "down" | "mute" | "unmute") && !a.parse::<u8>().is_ok_and(|n| n <= 100) {
                return Err("volume needs up, down, mute, unmute or 0-100".into());
            }
            Command::Volume { action: a }
        }
        "minimize" | "minimise" => Command::Window { action: "minimize".into() },
        "maximize" | "maximise" => Command::Window { action: "maximize".into() },
        "restore" => Command::Window { action: "restore".into() },
        "monitor" | "display" | "screen" => Command::Monitor { index: int(t(1))?.max(1) as u32 },
        "inspect" | "zoom" => Command::Inspect { x: int(t(1))?, y: int(t(2))?, w: int(t(3))?, h: int(t(4))? },
        "say" | "tell" | "reply" => Command::Say { text: rest_text(&toks, line, 1)? },
        "answer" => Command::Answer { text: rest_text(&toks, line, 1)? },
        "note" | "remember" => Command::Note { text: rest_text(&toks, line, 1)? },
        "done" | "finish" | "finished" | "complete" => Command::Done {
            summary: if toks.len() > 1 { rest_text(&toks, line, 1)? } else { String::new() },
        },
        "point" => {
            let (at, i) = target(&toks, 1)?;
            Command::Point { at, label: label_at(&toks, i) }
        }
        "box" | "highlight" | "rect" => Command::Box {
            x: int(t(1))?,
            y: int(t(2))?,
            w: int(t(3))?,
            h: int(t(4))?,
            label: label_at(&toks, 5),
        },
        "arrow" => Command::Arrow {
            x1: int(t(1))?,
            y1: int(t(2))?,
            x2: int(t(3))?,
            y2: int(t(4))?,
            label: label_at(&toks, 5),
        },
        "circle" | "ring" => {
            let (at, i) = target(&toks, 1)?;
            // An optional radius follows a point, never an element.
            let (r, i) = match (&at, int(t(i))) {
                (Target::Point(..), Ok(r)) => (Some(r.clamp(4, 2000)), i + 1),
                _ => (None, i),
            };
            Command::Circle { at, r, label: label_at(&toks, i) }
        }
        "ellipse" | "oval" => Command::Ellipse {
            x: int(t(1))?,
            y: int(t(2))?,
            w: int(t(3))?,
            h: int(t(4))?,
            label: label_at(&toks, 5),
        },
        "draw" | "freehand" | "scribble" | "stroke" | "path" => {
            let mut points = Vec::new();
            let mut i = 1;
            while let (Ok(x), Ok(y)) = (int(t(i)), int(t(i + 1))) {
                points.push((x, y));
                i += 2;
            }
            if points.len() < 2 {
                return Err("draw needs at least two points: draw X1 Y1 X2 Y2 ...".into());
            }
            points.truncate(256);
            Command::Draw { points, label: label_at(&toks, i) }
        }
        "clear" | "erase" => Command::Clear,
        other => return Err(format!("unknown command {other:?}")),
    };
    Ok(cmd)
}

fn one_key(t: Option<&Tok>) -> Result<Key, String> {
    let w = string(t)?;
    Key::parse(&w).ok_or_else(|| format!("unknown key {w:?}"))
}

pub fn parse_combo(combo: &str) -> Result<Vec<Key>, String> {
    // "ctrl++" means ctrl and plus; "ctrl+-" ctrl and minus.
    let mut parts: Vec<String> = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = combo.trim().chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '+' && !cur.is_empty() {
            parts.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
        i += 1;
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    if parts.is_empty() {
        return Err("empty key combo".into());
    }
    let mut keys = Vec::new();
    for p in parts {
        let k = Key::parse(&p).ok_or_else(|| format!("unknown key {p:?}"))?;
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    // Modifiers first, in a stable order.
    keys.sort_by_key(|k| match k.as_str() {
        "ctrl" => 0,
        "alt" => 1,
        "shift" => 2,
        "win" => 3,
        _ => 4,
    });
    Ok(keys)
}

/// Splits a stream of text deltas into complete lines.
#[derive(Default)]
pub struct LineSplitter {
    buf: String,
}

impl LineSplitter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed a delta; returns every line completed by it. Caps partial buffer at 64 KiB.
    pub fn push(&mut self, delta: &str) -> Vec<String> {
        const MAX_LINE_BYTES: usize = 64 * 1024;
        if self.buf.len() < MAX_LINE_BYTES {
            let take = MAX_LINE_BYTES - self.buf.len();
            if delta.len() <= take {
                self.buf.push_str(delta);
            } else {
                let mut end = take;
                while !delta.is_char_boundary(end) {
                    end -= 1;
                }
                self.buf.push_str(&delta[..end]);
            }
        }
        let mut out = Vec::new();
        while let Some(pos) = self.buf.find('\n') {
            let line: String = self.buf.drain(..=pos).collect();
            let line = line.trim_end_matches(['\n', '\r']).to_string();
            out.push(line);
        }
        out
    }

    /// The trailing partial line once the stream ends.
    pub fn finish(&mut self) -> Option<String> {
        let rest = std::mem::take(&mut self.buf);
        let rest = rest.trim();
        (!rest.is_empty()).then(|| rest.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Command {
        parse_line(s).expect("parsed")
    }

    #[test]
    fn clicks() {
        assert_eq!(p("click 10 20"), Command::Click { at: Target::Point(10, 20), button: Button::Left, count: 1 });
        assert_eq!(p("click 10 20 right x2"), Command::Click { at: Target::Point(10, 20), button: Button::Right, count: 2 });
        assert_eq!(p("double #4"), Command::Click { at: Target::Element(4), button: Button::Left, count: 2 });
        assert_eq!(p("1. click 3.6 4"), Command::Click { at: Target::Point(4, 4), button: Button::Left, count: 1 });
        assert_eq!(p("- `click 5 6`"), Command::Click { at: Target::Point(5, 6), button: Button::Left, count: 1 });
    }

    #[test]
    fn typing_and_keys() {
        assert_eq!(p(r#"type "a \"b\"\nc""#), Command::Type { target: None, text: "a \"b\"\nc".into() });
        assert_eq!(p(r#"type #7 "hi""#), Command::Type { target: Some(7), text: "hi".into() });
        assert_eq!(p("type hello world"), Command::Type { target: None, text: "hello world".into() });
        let Command::Press { keys } = p("press Shift+Control+T") else { panic!() };
        assert_eq!(keys.iter().map(|k| k.as_str()).collect::<Vec<_>>(), ["ctrl", "shift", "t"]);
        let Command::Press { keys } = p("press ctrl++") else { panic!() };
        assert_eq!(keys.iter().map(|k| k.as_str()).collect::<Vec<_>>(), ["ctrl", "="]);
        assert_eq!(p("press #3"), Command::PressElement { id: 3 });
        assert!(matches!(p("press hyperdrive"), Command::Unknown { .. }));
    }

    #[test]
    fn scroll_forms() {
        assert_eq!(p("scroll 1 2 down"), Command::Scroll { x: 1, y: 2, dir: ScrollDir::Down, notches: 3 });
        assert_eq!(p("scroll 1 2 up 5"), Command::Scroll { x: 1, y: 2, dir: ScrollDir::Up, notches: 5 });
        assert_eq!(p("scroll 1 2 0 -300"), Command::Scroll { x: 1, y: 2, dir: ScrollDir::Up, notches: 3 });
    }

    #[test]
    fn misc() {
        assert_eq!(p("wait 2s"), Command::Wait { ms: 2000 });
        assert_eq!(p("wait 99999"), Command::Wait { ms: 10000 });
        assert_eq!(p("open \"Notepad\""), Command::Open { name: "Notepad".into() });
        assert_eq!(p("done"), Command::Done { summary: String::new() });
        assert_eq!(p("window minimize"), Command::Window { action: "minimize".into() });
        assert_eq!(p("window monitor 2"), Command::Window { action: "monitor:2".into() });
        assert_eq!(p("window snap left"), Command::Window { action: "snap:left".into() });
        assert_eq!(p("window monitor 2").to_string(), "window monitor 2");
        assert_eq!(p("window snap left").to_string(), "window snap left");
        assert_eq!(p("open \"C:\\Windows\\System32\""), Command::Open { name: "C:\\Windows\\System32".into() });
        assert_eq!(p("attach \"C:\\temp\\new.png\""), Command::Attach { path: "C:\\temp\\new.png".into() });
        assert_eq!(p("attach \"latest screenshot\"").to_string(), "attach \"latest screenshot\"");
        assert_eq!(p("point 210,323 \"Mesh\""), p("point 210 323 \"Mesh\""));
        assert_eq!(p("type 1,5"), Command::Type { target: None, text: "1,5".into() });
        assert_eq!(p("reveal \"C:\\temp\\new.txt\""), Command::Reveal { path: "C:\\temp\\new.txt".into() });
        assert_eq!(p("open \"C:\\\\Users\\\\me\""), Command::Open { name: "C:\\Users\\me".into() });
        assert_eq!(p("open Notepad"), Command::Open { name: "Notepad".into() });
        let o = Command::Open { name: "C:\\new folder\\x".into() };
        assert_eq!(p(&o.to_string()), o, "paths round-trip");
        assert_eq!(p("maximize"), Command::Window { action: "maximize".into() });
        assert_eq!(p("switch \"Chrome\""), Command::Switch { name: "Chrome".into() });
        assert_eq!(p("switch to \"Google Colab\""), Command::Switch { name: "Google Colab".into() });
        assert_eq!(p("switch"), Command::Switch { name: String::new() });
        assert_eq!(p("volume 40%"), Command::Volume { action: "40".into() });
        assert!(matches!(p("volume 400"), Command::Unknown { .. }));
        assert_eq!(p(&Command::Switch { name: "Word".into() }.to_string()), Command::Switch { name: "Word".into() });
        assert!(matches!(p("window explode"), Command::Unknown { .. }));
        assert_eq!(p("point #2 \"here\""), Command::Point { at: Target::Element(2), label: "here".into() });
        assert_eq!(p("circle 100 200 40 \"here\""), Command::Circle { at: Target::Point(100, 200), r: Some(40), label: "here".into() });
        assert_eq!(p("circle #3 Save"), Command::Circle { at: Target::Element(3), r: None, label: "Save".into() });
        assert_eq!(p("ellipse 1 2 30 40"), Command::Ellipse { x: 1, y: 2, w: 30, h: 40, label: String::new() });
        assert_eq!(p("draw 0 0, 10 5, 20 0 \"wave\""), Command::Draw { points: vec![(0, 0), (10, 5), (20, 0)], label: "wave".into() });
        assert!(matches!(p("draw 5 5"), Command::Unknown { .. }));
        for line in ["circle 100 200 40 \"a\"", "draw 0 0 10 5 \"b\""] {
            assert_eq!(p(&p(line).to_string()), p(line), "round trip {line}");
        }
        assert!(parse_line("```").is_none());
        // The backtick key itself (VS Code's terminal), bare or in quotes.
        for s in ["press ctrl+`", "`press ctrl+``", "press ctrl+backtick", "- press ctrl+`"] {
            assert_eq!(p(s).to_string(), "press ctrl+`", "{s}");
        }
        assert_eq!(p("click 5 6`").to_string(), "click 5 6");
        assert!(parse_line("   ").is_none());
        assert!(matches!(p("Sure! I will click it."), Command::Unknown { .. }));
    }

    #[test]
    fn display_roundtrip() {
        for s in [
            "click 1 2",
            "double 3 4",
            "right #5",
            "click 1 2 middle x3",
            "scroll 1 2 down 4",
            "type #3 \"x\\ny\"",
            "press ctrl+shift+t",
            "release all",
            "box 1 2 3 4 \"l\"",
        ] {
            assert_eq!(p(s).to_string(), s);
            assert_eq!(p(&p(s).to_string()), p(s));
        }
    }

    #[test]
    fn splitter() {
        let mut s = LineSplitter::new();
        assert!(s.push("cli").is_empty());
        assert_eq!(s.push("ck 1 2\npress en"), vec!["click 1 2"]);
        assert_eq!(s.push("ter\r\n"), vec!["press enter"]);
        assert_eq!(s.push("done"), Vec::<String>::new());
        assert_eq!(s.finish().as_deref(), Some("done"));
    }
}
