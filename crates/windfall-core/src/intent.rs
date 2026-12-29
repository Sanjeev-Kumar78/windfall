//! Windfall's own small model: reads an everyday request ("make this a bit
//! louder", "get rid of teams") and picks one command from a fixed list.
//!
//! It decides, it does not write: names and search words are copied from the
//! request, so it cannot make up an action. It runs on the processor in well
//! under a millisecond, with no network and no key. When it is not sure, or
//! the request has more than one step, it says nothing and the planner takes
//! over. What it picks still passes the safety gate.
//!
//! Two linear models over hashed words, letter groups and ideas
//! (`intent/words.txt`: "dismiss", "shut" and "बंद" are all "close"): one picks
//! the command, one marks which words are the name. English and Hindi. Trained by
//! `examples/train_intent.rs` from `intent/train.txt`; the weights are
//! `intent/model.bin`. Also trained on MASSIVE (CC BY 4.0) and CLINC150
//! (CC BY 3.0), see `intent/prepare.py`.

use crate::command::{parse_combo, Command, ScrollDir};
use crate::instant::{google_url, match_instant, named_press, strip_lead, strip_tail, youtube_url};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, OnceLock, RwLock};

/// The commands it can pick. `other` means: not one of these, ask the planner.
/// The order is part of the model file: train again after changing it.
pub const INTENTS: &[&str] = &[
    "other", "scroll_down", "scroll_up", "top", "bottom", "vol_up", "vol_down", "vol_set", "mute", "unmute", "open", "switch", "switch_other", "minimize",
    "minimize_app", "maximize", "maximize_app", "restore", "close", "close_app", "snap_left", "snap_right", "new_tab", "close_tab", "next_tab", "prev_tab",
    "reopen_tab", "new_window", "back", "forward", "refresh", "zoom_in", "zoom_out", "zoom_reset", "copy", "paste", "cut", "undo", "redo", "select_all", "save",
    "find", "play_pause", "next_track", "prev_track", "task_view", "show_desktop", "new_desktop", "next_desktop", "prev_desktop", "close_desktop", "screenshot",
    "start_menu", "web", "youtube", "type", "key", "click", "site", "bold", "italic", "underline", "print", "scroll_left", "scroll_right",
];

/// Intents that need a name or search words from the request.
pub fn takes_slot(intent: &str) -> bool {
    matches!(intent, "open" | "switch" | "minimize_app" | "maximize_app" | "close_app" | "web" | "youtube" | "type" | "key" | "click" | "site")
}

/// How sure it must be. Closing and changing things need more than scrolling.
fn needed(intent: &str) -> f32 {
    match intent {
        "close" | "close_app" | "close_tab" | "close_desktop" | "cut" | "paste" | "save" | "undo" | "redo" => 0.80,
        "type" => 0.60,
        _ => 0.65,
    }
}

pub const DIM: usize = 1 << 14;
pub const SLOT_DIM: usize = 1 << 12;

fn hash(parts: &[&str]) -> u32 {
    let mut h = 0x811c_9dc5u32;
    for p in parts {
        for b in p.bytes().chain([0x1f]) {
            h = (h ^ b as u32).wrapping_mul(0x0100_0193);
        }
    }
    h ^ (h >> 15)
}

/// A word in lowercase without apostrophes, and where it is in the request.
#[derive(Debug, Clone)]
pub struct Tok {
    pub w: String,
    pub at: (usize, usize),
}

pub fn tokens(s: &str) -> Vec<Tok> {
    // Hindi joins letters with signs that do not count as letters themselves.
    let letter = |c: char| c.is_alphanumeric() || matches!(c, '\u{900}'..='\u{963}' | '\u{970}'..='\u{97f}' | '\u{200d}');
    let mut out: Vec<Tok> = Vec::new();
    let mut start = None;
    for (i, c) in s.char_indices().chain([(s.len(), ' ')]) {
        let inside = letter(c) || matches!(c, '\'' | '’');
        match (inside, start) {
            (true, None) => start = Some(i),
            (false, Some(a)) => {
                let w: String = s[a..i].to_lowercase().chars().filter(|c| letter(*c) && *c != '\u{200d}').collect();
                if !w.is_empty() {
                    out.push(Tok { w, at: (a, i) });
                }
                start = None;
            }
            _ => {}
        }
    }
    out
}

/// The idea behind a word: "_" for small words, None for one it does not know.
pub fn idea(w: &str) -> Option<&'static str> {
    static IDEAS: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    let map = IDEAS.get_or_init(|| {
        let mut m = HashMap::new();
        for (k, words) in include_str!("../intent/words.txt").lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.split_once(": ")) {
            for w in words.split_whitespace() {
                m.entry(w).or_insert(k);
            }
        }
        m
    });
    map.get(w).copied().or_else(|| w.bytes().all(|b| b.is_ascii_digit()).then_some("9"))
}

/// Ideas (in any order, so Hindi word order reads the same), then words, word
/// pairs, and letter groups (so "lauder" is still near "louder"). Training also
/// uses ideas alone, so that they can carry a request in words it never saw.
pub fn features(t: &[Tok], words: bool) -> Vec<u32> {
    let mut f = Vec::with_capacity(t.len() * 12);
    let ideas: Vec<&str> = t.iter().map(|t| idea(&t.w).unwrap_or("?")).filter(|k| *k != "_").collect();
    let known: Vec<&str> = ideas.iter().copied().filter(|k| *k != "?").collect();
    f.push(hash(&["unknown", ["0", "1", "2", "3", "4+"][(ideas.len() - known.len()).min(4)]]));
    f.push(hash(&["ideas", ["0", "1", "2", "3", "4", "5+"][known.len().min(5)]]));
    f.push(hash(&["kfirst", ideas.first().unwrap_or(&"$")]));
    for (i, k) in known.iter().enumerate() {
        f.push(hash(&["k", k]));
        for l in &known[i + 1..] {
            f.push(hash(&["kk", k.min(l), k.max(l)]));
        }
    }
    for p in ideas.windows(2) {
        f.push(hash(&["ko", p[0], p[1]]));
    }
    if !words {
        f.iter_mut().for_each(|h| *h %= DIM as u32);
        return f;
    }
    let word = |i: usize| t.get(i).map_or("$", |t| if t.w.bytes().all(|b| b.is_ascii_digit()) { "9" } else { t.w.as_str() });
    f.push(hash(&["first", word(0)]));
    f.push(hash(&["len", ["1", "2", "3", "4", "5", "6", "7+"][t.len().clamp(1, 7) - 1]]));
    for i in 0..t.len() {
        let w = word(i);
        f.push(hash(&["w", w]));
        f.push(hash(&["2", w, word(i + 1)]));
        if i + 2 < t.len() {
            f.push(hash(&["s", w, word(i + 2)]));
        }
        let cs: Vec<char> = format!("^{w}$").chars().collect();
        for g in cs.windows(4) {
            f.push(hash(&["c", &g.iter().collect::<String>()]));
        }
    }
    f.iter_mut().for_each(|h| *h %= DIM as u32);
    f
}

/// What tells whether word `i` is part of the name: its neighbours and the intent.
pub fn slot_features(t: &[Tok], i: usize, intent: usize, words: bool) -> Vec<u32> {
    let word = |k: isize| if k < 0 { "^" } else { t.get(k as usize).map_or("$", |t| t.w.as_str()) };
    let k = i as isize;
    let (w, p, pp, n, it) = (word(k), word(k - 1), word(k - 2), word(k + 1), INTENTS[intent]);
    let kind = |w: &str| if matches!(w, "^" | "$") { "$" } else { idea(w).unwrap_or("?") };
    let (kw, kp, kn) = (kind(w), kind(p), kind(n));
    let mut f = vec![
        hash(&["kw", kw]), hash(&["kwi", it, kw]), hash(&["kp", kp, kw]), hash(&["kn", kn, kw]), hash(&["kpi", it, kp]), hash(&["kni", it, kn]),
        hash(&["ends", if p == "^" { "y" } else { "n" }, if n == "$" { "y" } else { "n" }]),
    ];
    if !words {
        f.iter_mut().for_each(|h| *h %= SLOT_DIM as u32);
        return f;
    }
    f.extend([
        hash(&["w", w]), hash(&["p", p]), hash(&["n", n]), hash(&["pw", p, w]), hash(&["wn", w, n]), hash(&["ppp", pp, p]), hash(&["it", it]), hash(&["iw", it, w]),
        hash(&["ip", it, p]), hash(&["in", it, n]), hash(&["pos", ["0", "1", "2", "3", "4", "5+"][i.min(5)]]), hash(&["end", if i + 1 == t.len() { "y" } else { "n" }, w]),
    ]);
    f.iter_mut().for_each(|h| *h %= SLOT_DIM as u32);
    f
}

/// In the file each weight is one signed byte, with one scale per output.
#[derive(Clone)]
pub struct Model {
    pub weights: Vec<f32>,
    pub slot: Vec<f32>,
}

const MAGIC: &[u8; 4] = b"WFI2";

impl Model {
    pub fn to_bytes(&self) -> Vec<u8> {
        let (mut scales, mut small) = (Vec::new(), Vec::new());
        for w in self.weights.chunks(DIM).chain([&self.slot[..]]) {
            let scale = w.iter().fold(1e-9f32, |m, v| m.max(v.abs())) / 127.0;
            scales.extend(scale.to_le_bytes());
            small.extend(w.iter().map(|v| (v / scale).round() as i8 as u8));
        }
        [MAGIC.to_vec(), (INTENTS.len() as u32).to_le_bytes().to_vec(), scales, small].concat()
    }

    pub fn from_bytes(b: &[u8]) -> Option<Model> {
        let n = INTENTS.len();
        let head = 8 + (n + 1) * 4;
        if b.len() != head + n * DIM + SLOT_DIM || &b[..4] != MAGIC || b[4..8] != (n as u32).to_le_bytes() {
            return None;
        }
        let scale = |i: usize| f32::from_le_bytes(b[8 + i * 4..12 + i * 4].try_into().expect("4 bytes"));
        let read = |i: usize, w: &[u8]| w.iter().map(|x| *x as i8 as f32 * scale(i)).collect::<Vec<_>>();
        let (words, slot) = b[head..].split_at(n * DIM);
        Some(Model { weights: words.chunks(DIM).enumerate().flat_map(|(i, w)| read(i, w)).collect(), slot: read(n, slot) })
    }

    /// The probability of each intent.
    fn odds(&self, f: &[u32]) -> Vec<f32> {
        let norm = 1.0 / (f.len() as f32).sqrt();
        let z: Vec<f32> = self.weights.chunks(DIM).map(|w| f.iter().map(|h| w[*h as usize]).sum::<f32>() * norm).collect();
        let top = z.iter().copied().fold(f32::MIN, f32::max);
        let sum: f32 = z.iter().map(|v| (v - top).exp()).sum();
        z.iter().map(|v| (v - top).exp() / sum).collect()
    }

    /// The most likely intent and its probability.
    pub fn pick(&self, t: &[Tok]) -> (usize, f32) {
        let p = self.odds(&features(t, true));
        let top = (0..p.len()).max_by(|a, b| p[*a].total_cmp(&p[*b])).unwrap_or(0);
        (top, p[top])
    }

    fn slot_score(&self, f: &[u32]) -> f32 {
        f.iter().map(|h| self.slot[*h as usize]).sum()
    }

    /// The run of words most likely to be the name.
    pub fn span(&self, t: &[Tok], intent: usize) -> Option<(usize, usize)> {
        best_run(&(0..t.len()).map(|i| self.slot_score(&slot_features(t, i, intent, true))).collect::<Vec<_>>())
    }

    /// Nudge the weights until this one phrase reads as it should.
    fn teach(&mut self, t: &[Tok], intent: usize, name: Option<(usize, usize)>) {
        let f = features(t, true);
        let norm = 1.0 / (f.len() as f32).sqrt();
        for _ in 0..60 {
            let p = self.odds(&f);
            if p[intent] > 0.93 {
                break;
            }
            for (c, w) in self.weights.chunks_mut(DIM).enumerate() {
                let d = (p[c] - f32::from(u8::from(c == intent))) * norm;
                f.iter().for_each(|h| w[*h as usize] -= d);
            }
        }
        for _ in 0..60 {
            if name.is_none() || self.span(t, intent) == name {
                break;
            }
            let (a, b) = name.unwrap_or_default();
            for i in 0..t.len() {
                let f = slot_features(t, i, intent, true);
                let d = 0.1 * (1.0 / (1.0 + (-self.slot_score(&f)).exp()) - f32::from(u8::from((a..b).contains(&i))));
                f.iter().for_each(|h| self.slot[*h as usize] -= d);
            }
        }
    }
}

/// The run with the largest sum, if any is above zero.
fn best_run(s: &[f32]) -> Option<(usize, usize)> {
    let (mut best, mut out) = (0.0, None);
    for a in 0..s.len() {
        let mut sum = 0.0;
        for (b, v) in s.iter().enumerate().skip(a) {
            sum += v;
            if sum > best {
                (best, out) = (sum, Some((a, b + 1)));
            }
        }
    }
    out
}

fn built_in() -> Option<&'static Model> {
    static M: OnceLock<Option<Model>> = OnceLock::new();
    M.get_or_init(|| Model::from_bytes(include_bytes!("../intent/model.bin"))).as_ref()
}

/// The model in use: the built-in one plus what this PC has learned.
static LIVE: RwLock<Option<Arc<Model>>> = RwLock::new(None);

fn model() -> Option<Arc<Model>> {
    if let Some(m) = LIVE.read().ok()?.clone() {
        return Some(m);
    }
    let base = built_in()?;
    let m = Arc::new(taught(base, &std::fs::read_to_string(learned_file(&crate::config::data_dir())).unwrap_or_default()));
    *LIVE.write().ok()? = Some(m.clone());
    Some(m)
}

// ---- learning from use -------------------------------------------------------

/// Plain text, one `intent name | phrase` per line. `? ` in front: seen once,
/// not used yet. Delete lines, or the file, to make it forget.
pub fn learned_file(dir: &Path) -> std::path::PathBuf {
    dir.join("learned_phrases.txt")
}

/// Right and wrong answers on the built-in check phrases.
fn health(m: &Model) -> (usize, usize) {
    let (right, _, wrong) = score(m, include_str!("../intent/dev.txt"));
    (right, wrong.len())
}

/// `base` after learning these lines, or `base` itself when that would make it
/// worse at what it already knew.
fn taught(base: &Model, lines: &str) -> Model {
    let mut m = base.clone();
    let (mut any, limit) = (false, health(base));
    for (want, said) in check_lines(lines).into_iter().filter(|(w, _)| !w.starts_with('?')) {
        let (intent, name) = want.split_once(' ').map_or((want.as_str(), None), |(a, b)| (a, Some(b)));
        let Some(y) = INTENTS.iter().position(|i| *i == intent) else { continue };
        let s = strip_tail(strip_lead(&said));
        let t = tokens(s);
        let span = name.and_then(|n| find_words(&t, n));
        if t.is_empty() || takes_slot(intent) != span.is_some() {
            continue;
        }
        let before = m.clone();
        m.teach(&t, y, span);
        let now = health(&m);
        if now.0 < limit.0 || now.1 > limit.1 {
            m = before;
        } else {
            any = true;
        }
    }
    if any { m } else { base.clone() }
}

fn find_words(t: &[Tok], name: &str) -> Option<(usize, usize)> {
    let n = tokens(name);
    (!n.is_empty()).then(|| t.windows(n.len()).position(|w| w.iter().zip(&n).all(|(a, b)| a.w == b.w)).map(|a| (a, a + n.len()))).flatten()
}

/// Which single intent (and name) these commands are, for this request.
fn intent_of(request: &str, cmds: &[Command]) -> Option<(&'static str, Option<String>)> {
    let name = match cmds.first()? {
        Command::Open { name } | Command::Switch { name } if !name.is_empty() => Some(name.clone()),
        _ => None,
    };
    let same = |a: &Command, b: &Command| match (a, b) {
        (Command::Scroll { dir: a, .. }, Command::Scroll { dir: b, .. }) => a == b,
        _ => a.to_string().eq_ignore_ascii_case(&b.to_string()),
    };
    INTENTS.iter().copied().find_map(|i| {
        // Never learned by itself: what closes, changes or types.
        if i == "other" || needed(i) >= 0.8 || takes_slot(i) != name.is_some() {
            return None;
        }
        let c = command_for(i, name.as_deref(), request, (0, 0))?;
        (c.len() == cmds.len() && c.iter().zip(cmds).all(|(a, b)| same(a, b))).then(|| (i, name.clone()))
    })
}

/// The planner solved a request this model had passed on: learn the wording.
/// Used at once when the model's own best guess was the same; otherwise only
/// after a second, similar request ends the same way. Returns what it learned.
pub fn learn(request: &str, cmds: &[Command]) -> Option<&'static str> {
    let (intent, m) = learn_in(&crate::config::data_dir(), &*model()?, request, cmds)?;
    *LIVE.write().ok()? = Some(Arc::new(m));
    Some(intent)
}

fn learn_in(dir: &Path, m: &Model, request: &str, cmds: &[Command]) -> Option<(&'static str, Model)> {
    let s = strip_tail(strip_lead(request.trim()));
    let t = tokens(s);
    if s.contains(['\n', '|', ';', '"']) || t.is_empty() || beyond_one_command(&t) || decide(m, request).is_some() {
        return None;
    }
    let (intent, name) = intent_of(request, cmds)?;
    if name.as_ref().is_some_and(|n| find_words(&t, n).is_none()) {
        return None;
    }
    let want = name.map_or(intent.to_string(), |n| format!("{intent} {}", n.to_lowercase()));
    let old = std::fs::read_to_string(learned_file(dir)).unwrap_or_default();
    let mut lines: Vec<String> = old.lines().map(str::to_string).collect();
    let near = |l: &String| {
        let Some((w, said)) = l.strip_prefix("? ").and_then(|l| l.split_once(" | ")) else { return false };
        let u = tokens(said);
        w.split(' ').next() == Some(intent) && 2 * t.iter().filter(|a| u.iter().any(|b| a.w == b.w)).count() >= t.len().max(u.len())
    };
    let sure = INTENTS[m.pick(&t).0] == intent || lines.iter().any(near);
    let line = format!("{want} | {s}");
    if !sure {
        lines.push(format!("? {line}"));
        save_lines(dir, &lines);
        return None;
    }
    // Learn the earlier similar ones along with it.
    let mut new: Vec<String> = lines.iter().filter(|l| near(l)).map(|l| l[2..].to_string()).collect();
    new.push(line);
    let better = taught(m, &new.join("\n"));
    if decide(&better, request).map(|d| d.0) != Some(intent) {
        return None;
    }
    lines.retain(|l| !near(l) && !l.ends_with(&format!(" | {s}")));
    lines.extend(new);
    save_lines(dir, &lines);
    Some((intent, better))
}

/// "That was wrong": leave this wording to the planner from now on.
pub fn unlearn(request: &str) -> bool {
    let dir = crate::config::data_dir();
    let s = strip_tail(strip_lead(request.trim()));
    if s.is_empty() || s.contains(['\n', '|']) || !model().is_some_and(|m| decide(&m, s).is_some()) {
        return false;
    }
    let mut lines: Vec<String> = std::fs::read_to_string(learned_file(&dir)).unwrap_or_default().lines().map(str::to_string).collect();
    lines.retain(|l| !l.ends_with(&format!(" | {s}")));
    lines.push(format!("other | {s}"));
    save_lines(&dir, &lines);
    if let Ok(mut l) = LIVE.write() {
        *l = None;
    }
    model().is_some_and(|m| decide(&m, s).is_none())
}

fn save_lines(dir: &Path, lines: &[String]) {
    // The newest 300 are plenty, and keep the start quick.
    let keep = &lines[lines.len().saturating_sub(300)..];
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(learned_file(dir), keep.join("\n") + "\n");
}

/// Requests one command cannot answer: several steps, conditions, "not", and
/// questions about how things work. Checked by rule, not left to the model.
fn beyond_one_command(t: &[Tok]) -> bool {
    let w = |i: usize| t.get(i).map_or("", |t| t.w.as_str());
    // "the page did not load" and "i dont need spotify" are plain requests.
    let plain = |i: usize| matches!(w(i), "not" | "dont") && matches!(w(i + 1), "load" | "need" | "like");
    let asks = idea(w(0)) == Some("ask") && w(1) != "windows" && w(1) != "apps" && w(1) != "programs"
        || matches!(w(0), "is" | "are" | "does" | "did" | "explain" | "should")
        || w(0) == "do" && w(1) == "you"
        || (w(0) == "what" && matches!(w(1), "is" | "does" | "happens" | "are" | "can"));
    t.len() > 12 || asks || (0..t.len()).any(|i| matches!(idea(w(i)), Some("and" | "not" | "when")) && !plain(i))
}

/// Whether a play request says which music, so more than the play key is needed.
fn names_music(t: &[Tok]) -> bool {
    const PLAIN: &[&str] = &[
        "play", "playing", "start", "stop", "pause", "paused", "unpause", "resume", "continue", "halt", "hold", "hit", "press", "turn", "put", "on", "off", "keep", "going", "music",
        "song", "songs", "track", "tune", "tunes", "audio", "video", "sound", "playback", "spotify", "some", "a", "an", "the", "my", "me", "this", "that", "it", "again", "now", "for",
        "please", "can", "could", "would", "you", "i", "want", "need", "like", "to", "hear", "listen", "let", "lets", "with", "from", "where", "left", "moment", "second", "sec",
        "minute", "bit", "just", "hey", "ok", "okay", "google", "olly", "back", "button", "गाना", "गाने", "गीत", "संगीत", "म्यूजिक", "म्यूज़िक", "चलाओ", "चलाएं", "बजाओ", "बजाएं",
        "चालू", "शुरू", "बंद", "रोको", "रोकें", "करो", "करें", "कर", "दो", "को", "कृपया", "कुछ", "मेरा", "मेरे", "यह", "ये",
    ];
    t.iter().any(|t| !PLAIN.contains(&t.w.as_str()) && !matches!(idea(&t.w), Some("music" | "play" | "stop" | "_")))
}

/// What the model read, before any rule or limit. For checks and training.
pub fn read(m: &Model, request: &str) -> Option<(&'static str, Option<String>, f32)> {
    let s = strip_tail(strip_lead(request.trim()));
    let t = tokens(s);
    if t.is_empty() {
        return None;
    }
    let (i, p) = m.pick(&t);
    let slot = takes_slot(INTENTS[i]).then(|| m.span(&t, i)).flatten().map(|(a, b)| s[t[a].at.0..t[b - 1].at.1].to_string());
    Some((INTENTS[i], slot, p))
}

/// As `read`, but only when it is one command and the model is sure of it.
pub fn decide(m: &Model, request: &str) -> Option<(&'static str, Option<String>)> {
    let s = strip_tail(strip_lead(request.trim()));
    if s.contains(['\n', ';', '"', '#', '[']) || beyond_one_command(&tokens(s)) {
        return None;
    }
    let (intent, slot, p) = read(m, request)?;
    if intent == "other" || p < needed(intent) || (takes_slot(intent) && slot.is_none()) {
        return None;
    }
    // "play reggae music" names what to play: the play key alone is wrong.
    if intent == "play_pause" && names_music(&tokens(s)) {
        return None;
    }
    // App names are short; "it" and "this" are not names.
    if !matches!(intent, "web" | "youtube" | "type" | "key" | "click" | "site") {
        if let Some(n) = &slot {
            if n.split_whitespace().count() > 3 || matches!(n.to_lowercase().as_str(), "it" | "this" | "that" | "everything" | "all" | "window" | "app" | "tab") {
                return None;
            }
        }
    }
    // Typing needs a word that says so, and words rather than a thing to write.
    if intent == "type" {
        let t = tokens(s);
        let has = |k: &str| t.iter().any(|t| idea(&t.w) == Some(k));
        if !(has("type") || has("write")) || has("doc") || has("person") || (has("send") && !has("9")) {
            return None;
        }
    }
    if intent == "site" && !slot.as_ref().is_some_and(|n| is_site(n)) {
        return None;
    }
    Some((intent, slot))
}

/// "go to github.com": the address, when nothing else is asked.
fn plain_site(request: &str) -> Option<String> {
    const ENDS: &[&str] = &["com", "org", "net", "io", "dev", "in", "edu", "gov", "co", "ai", "app", "me", "info", "rs", "uk", "us", "tv", "xyz", "tech"];
    let s = strip_tail(strip_lead(request.trim()));
    let mut sites = s.split_whitespace().filter(|w| is_site(w) && w.split('/').next().and_then(|h| h.rsplit('.').next()).is_some_and(|e| ENDS.contains(&e.to_lowercase().as_str())));
    let site = sites.next().filter(|_| sites.next().is_none())?;
    let rest = tokens(&s.replace(site, " "));
    let goes = |t: &Tok| matches!(idea(&t.w), Some("open" | "visit" | "page" | "web" | "show" | "_")) || matches!(t.w.as_str(), "browser" | "navigate");
    (!rest.is_empty() && rest.iter().all(goes)).then(|| site.to_string())
}

fn is_site(n: &str) -> bool {
    n.split_once('.').is_some_and(|(a, b)| !a.is_empty() && b.len() >= 2) && n.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '/' | '_'))
}

/// "the return key", "space bar", "control c" as a key combination.
fn key_name(said: &str) -> Option<String> {
    let w = tokens(said).into_iter().map(|t| t.w).filter(|w| !matches!(w.as_str(), "key" | "the" | "button" | "bar" | "once" | "arrow")).collect::<Vec<_>>();
    let fixed: Vec<&str> = w.iter().map(|w| match w.as_str() {
        "return" => "enter",
        "escape" => "esc",
        "spacebar" => "space",
        "control" => "ctrl",
        w => w,
    }).collect();
    let k = match fixed.as_slice() {
        ["page", d @ ("up" | "down")] => format!("page{d}"),
        k => k.join("+"),
    };
    parse_combo(&k).is_ok().then_some(k)
}

/// 0-100 in digits or words, for "put the sound at half".
pub fn percent(s: &str) -> Option<u8> {
    let t = tokens(s);
    let one = |w: &str| -> Option<u8> {
        const TENS: [&str; 11] = ["zero", "ten", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety", "hundred"];
        w.parse().ok().or_else(|| TENS.iter().position(|x| *x == w).map(|i| i as u8 * 10)).or(match w {
            "half" => Some(50),
            "full" | "max" | "maximum" => Some(100),
            _ => None,
        })
    };
    const UNITS: [&str; 9] = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine"];
    let i = t.iter().position(|t| one(&t.w).is_some())?;
    let mut n = one(&t[i].w)?;
    let mut rest = &t[i + 1..];
    // "fifty five"
    if let Some(u) = rest.first().and_then(|t| UNITS.iter().position(|u| *u == t.w)).filter(|_| (20..=90).contains(&n) && !t[i].w.starts_with(|c: char| c.is_ascii_digit())) {
        n += u as u8 + 1;
        rest = &rest[1..];
    }
    let more = rest.iter().any(|t| one(&t.w).is_some() || UNITS.contains(&t.w.as_str()));
    (n <= 100 && !more).then_some(n)
}

/// The command for a request in plain words, or None to ask the planner.
/// `center` is the screenshot-pixel centre of the active display.
pub fn match_own(request: &str, center: (i32, i32)) -> Option<Vec<Command>> {
    let (intent, slot) = decide(&*model()?, request)?;
    command_for(intent, slot.as_deref(), request, center)
}

/// "push the Next button", "Submit पर क्लिक करो": the control to look up on screen.
pub fn own_press(request: &str) -> Option<String> {
    decide(&*model()?, request).filter(|d| d.0 == "click")?.1
}

/// A whole request: one command, or up to four simple steps ("open notepad and
/// type hello"). Every step must be clear, or the planner gets all of it.
pub fn understand(request: &str, center: (i32, i32)) -> Option<Vec<Command>> {
    let s = strip_tail(strip_lead(request.trim()));
    let one = |s: &str| plain_site(s).map(|n| vec![Command::Open { name: format!("https://{n}") }]).or_else(|| match_instant(s, center)).or_else(|| {
        // "click Save" names a control; "select everything" and "hit enter" do not.
        let ours = named_press(s).is_none() || decide(&*model()?, s).is_some_and(|d| matches!(d.0, "key" | "select_all"));
        ours.then(|| match_own(s, center)).flatten()
    });
    let t = tokens(s);
    let mut parts: Vec<(usize, usize)> = Vec::new();
    let mut from = 0;
    if !s.contains(['"', '\n']) {
        for (i, k) in t.iter().enumerate() {
            let comma = i > 0 && s[t[i - 1].at.1..k.at.0].contains([',', ';']);
            if comma && t[i - 1].at.1 > from {
                parts.push((from, t[i - 1].at.1));
                from = k.at.0;
            }
            if idea(&k.w) == Some("and") {
                if k.at.0 > from {
                    parts.push((from, k.at.0));
                }
                from = k.at.1;
            }
        }
    }
    if parts.is_empty() {
        return one(request);
    }
    if from < s.len() {
        parts.push((from, s.len()));
    }
    let mut done: Vec<((usize, usize), Vec<Command>)> = Vec::new();
    for (a, b) in parts {
        if let Some(c) = one(&s[a..b]) {
            done.push(((a, b), c));
            continue;
        }
        // "salt and pepper", "cats and dogs": part of the text, not a step.
        let (last, _) = done.last()?;
        let words = tokens(&s[a..b]);
        let verb = |t: Option<&Tok>| t.and_then(|t| idea(&t.w)).is_some_and(|k| !matches!(k, "9" | "music" | "page" | "text" | "file" | "and"));
        let small = |t: &&Tok| idea(&t.w) != Some("_");
        if verb(words.iter().find(small)) || verb(words.iter().rev().find(small)) || crate::instant::is_request(&s[a..b]) {
            return None;
        }
        let whole = (last.0, b);
        let c = free_text(&s[whole.0..whole.1], center)?;
        *done.last_mut()? = (whole, c);
    }
    (done.len() <= 4).then(|| done.into_iter().flat_map(|d| d.1).collect())
}

/// Typed text or a search, where "and" may be part of the words.
fn free_text(s: &str, center: (i32, i32)) -> Option<Vec<Command>> {
    let s = s.trim();
    let first = tokens(s).iter().position(|t| idea(&t.w) == Some("and"))?;
    let t = tokens(s);
    let (head, tail) = (&s[..t[first].at.0], &s[t[first].at.0..]);
    let whole = |x: &str| format!("{} {}", x.trim_end(), tail.trim());
    let one = |s: &str| match_instant(s, center).or_else(|| match_own(s, center));
    let mut c = one(head.trim())?;
    match c.last_mut()? {
        Command::Type { text, .. } => *text = whole(text),
        Command::Open { name } => {
            let (_, slot) = decide(&*model()?, head).filter(|d| matches!(d.0, "web" | "youtube"))?;
            *name = if name.contains("youtube.com") { youtube_url(&whole(&slot?)) } else { google_url(&whole(&slot?)) };
        }
        _ => return None,
    }
    Some(c)
}

fn command_for(intent: &str, slot: Option<&str>, request: &str, center: (i32, i32)) -> Option<Vec<Command>> {
    // "the calculator" is the calculator.
    let bare = |s: &str| if intent == "type" { s.to_string() } else { s.strip_prefix("the ").or(s.strip_prefix("my ")).unwrap_or(s).to_string() };
    let slot = slot.map(bare);
    let press = |k: &str| Some(vec![Command::Press { keys: parse_combo(k).ok()? }]);
    let window = |a: &str| Some(vec![Command::Window { action: a.into() }]);
    let volume = |a: String| Some(vec![Command::Volume { action: a }]);
    let named = |a: &str| Some(vec![Command::Switch { name: slot.clone()? }, Command::Window { action: a.into() }]);
    let scroll = |dir| {
        let t = tokens(request);
        let has = |l: &[&str]| t.iter().any(|t| l.contains(&t.w.as_str()) || idea(&t.w).is_some_and(|k| l.contains(&k)));
        let notches = if has(&["lot", "far", "way"]) { 10 } else if has(&["bit", "some"]) { 2 } else { 5 };
        Some(vec![Command::Scroll { x: center.0, y: center.1, dir, notches }])
    };
    match intent {
        "scroll_down" => scroll(ScrollDir::Down),
        "scroll_up" => scroll(ScrollDir::Up),
        "top" => press("ctrl+home"),
        "bottom" => press("ctrl+end"),
        "vol_up" => volume("up".into()),
        "vol_down" => volume("down".into()),
        "vol_set" => volume(percent(request)?.to_string()),
        "mute" | "unmute" => volume(intent.into()),
        "open" => Some(vec![Command::Open { name: slot? }]),
        "switch" => Some(vec![Command::Switch { name: slot? }]),
        "switch_other" => Some(vec![Command::Switch { name: String::new() }]),
        "minimize" | "maximize" | "restore" | "close" => window(intent),
        "minimize_app" => named("minimize"),
        "maximize_app" => named("maximize"),
        "close_app" => named("close"),
        "snap_left" => window("snap:left"),
        "snap_right" => window("snap:right"),
        "new_tab" => press("ctrl+t"),
        "close_tab" => press("ctrl+w"),
        "next_tab" => press("ctrl+tab"),
        "prev_tab" => press("ctrl+shift+tab"),
        "reopen_tab" => press("ctrl+shift+t"),
        "new_window" => press("ctrl+n"),
        "back" => press("alt+left"),
        "forward" => press("alt+right"),
        "refresh" => press("f5"),
        "zoom_in" => press("ctrl+="),
        "zoom_out" => press("ctrl+-"),
        "zoom_reset" => press("ctrl+0"),
        "copy" => press("ctrl+c"),
        "paste" => press("ctrl+v"),
        "cut" => press("ctrl+x"),
        "undo" => press("ctrl+z"),
        "redo" => press("ctrl+y"),
        "select_all" => press("ctrl+a"),
        "save" => press("ctrl+s"),
        "find" => press("ctrl+f"),
        "play_pause" => press("playpause"),
        "next_track" => press("nexttrack"),
        "prev_track" => press("prevtrack"),
        "task_view" => press("win+tab"),
        "show_desktop" => press("win+d"),
        "new_desktop" => press("ctrl+win+d"),
        "next_desktop" => press("ctrl+win+right"),
        "prev_desktop" => press("ctrl+win+left"),
        "close_desktop" => press("ctrl+win+f4"),
        "screenshot" => press("shift+win+s"),
        "start_menu" => press("win"),
        "web" => Some(vec![Command::Open { name: google_url(&slot?) }]),
        "youtube" => Some(vec![Command::Open { name: youtube_url(&slot?) }]),
        "type" => Some(vec![Command::Type { target: None, text: slot? }]),
        "key" => press(&key_name(&slot?)?),
        "site" => Some(vec![Command::Open { name: format!("https://{}", slot?) }]),
        "bold" => press("ctrl+b"),
        "italic" => press("ctrl+i"),
        "underline" => press("ctrl+u"),
        "print" => press("ctrl+p"),
        "scroll_left" => scroll(ScrollDir::Left),
        "scroll_right" => scroll(ScrollDir::Right),
        // `own_press` looks the control up on screen.
        _ => None,
    }
}

/// The lines of a check file: what is expected (with its name) and the phrase.
pub fn check_lines(file: &str) -> Vec<(String, String)> {
    file.lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once(" | "))
        .map(|(a, b)| (a.trim().to_lowercase(), b.trim().to_string()))
        .collect()
}

/// How `decide` did on a check file: right, handed to the planner although it
/// was one command, and wrong (acted on the wrong thing), with the details.
pub fn score(m: &Model, file: &str) -> (usize, Vec<String>, Vec<String>) {
    let (mut right, mut passed, mut wrong) = (0, Vec::new(), Vec::new());
    for (want, said) in check_lines(file) {
        let got = match decide(m, &said) {
            None => "other".to_string(),
            Some(("vol_set", _)) => percent(&said).map_or("other".into(), |n| format!("vol_set {n}")),
            Some((i, s)) => s.map_or(i.to_string(), |s| format!("{i} {}", s.to_lowercase())),
        };
        if got == want {
            right += 1;
        } else if got == "other" {
            passed.push(format!("{said:?} ({want}; read {:?})", read(m, &said)));
        } else {
            wrong.push(format!("{said:?}: wanted {want}, got {got}"));
        }
    }
    (right, passed, wrong)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_file_fits_this_version() {
        assert!(built_in().is_some(), "intent/model.bin is out of date: cargo run --release -p windfall-core --example train_intent");
    }

    #[test]
    fn unseen_phrases() {
        let m = built_in().unwrap();
        let file = include_str!("../intent/test.txt");
        let (right, passed, wrong) = score(m, file);
        let n = check_lines(file).len();
        assert!(wrong.len() * 100 <= n * 3, "{} of {n} wrong: {wrong:#?}", wrong.len());
        assert!(right * 100 >= n * 80, "{right} of {n} right; passed on: {passed:#?}");
    }

    #[test]
    fn becomes_commands_and_leaves_tasks() {
        let c = |s: &str| match_own(s, (640, 360)).map(|v| v.iter().map(|c| c.to_string()).collect::<Vec<_>>().join("; "));
        assert_eq!(c("Could you make it a bit louder?").as_deref(), Some("volume up"));
        assert_eq!(c("fire up Spotify for me").as_deref(), Some("open \"Spotify\""));
        for s in ["open word and write a letter", "don't close this window", "how do I undo", "close all windows except chrome", "", "press #4", "play reggae music", "delete the file \"a\""] {
            assert_eq!(c(s), None, "{s}");
        }
    }

    fn cmds(s: &str) -> String {
        understand(s, (640, 360)).map_or("none".into(), |v| v.iter().map(|c| c.to_string()).collect::<Vec<_>>().join("; "))
    }

    #[test]
    fn simple_steps() {
        assert_eq!(cmds("open notepad and type salt and pepper"), "open \"notepad\"; type \"salt and pepper\"");
        assert_eq!(cmds("type hello and press enter"), "type \"hello\"; press enter");
        for s in ["type hello and send it to Priya", "open paint and draw a house", "close this and delete the file", "copy this and don't paste it"] {
            assert_eq!(cmds(s), "none", "{s}");
        }
    }

    #[test]
    fn whole_requests() {
        for (file, least) in [(include_str!("../intent/basic_test.txt"), 80), (include_str!("../intent/hindi_test.txt"), 70)] {
            let lines: Vec<_> = file.lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.rsplit_once(" | ")).collect();
            let got = |s: &str| match cmds(s) {
                c if c != "none" => c,
                c => named_press(s).or_else(|| own_press(s)).map_or(c, |n| format!("click {n}")),
            };
            let right = lines.iter().filter(|(want, said)| got(said).eq_ignore_ascii_case(want)).count();
            assert!(right * 100 >= lines.len() * least, "{right} of {}", lines.len());
        }
    }

    #[test]
    fn learns_and_forgets_safely() {
        let dir = std::env::temp_dir().join(format!("windfall-learn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let m = built_in().unwrap();
        let tab = [Command::Press { keys: parse_combo("ctrl+t").unwrap() }];
        let (a, b) = ("gimme one of those tabby thingies", "gimme some of those tabby thingies");
        assert!(decide(m, a).is_none());
        // Once may be chance; a second similar one is learned (or at once, when it had guessed so).
        let first = learn_in(&dir, m, a, &tab);
        let learned = learn_in(&dir, first.as_ref().map_or(m, |f| &f.1), b, &tab).or(first).expect("learned");
        assert_eq!(learned.0, "new_tab");
        assert!(health(&learned.1).0 >= health(m).0 && health(&learned.1).1 <= health(m).1);
        // The same after a restart.
        let again = taught(m, &std::fs::read_to_string(learned_file(&dir)).unwrap());
        for s in [a, b] {
            assert!(decide(&again, s).is_some_and(|d| d.0 == "new_tab"), "{s}");
        }
        // Closing is never learned by itself, and a bad lesson that breaks others is refused.
        assert!(learn_in(&dir, m, "zap the thing", &[Command::Window { action: "close".into() }]).is_none());
        let bad = taught(m, "close | scroll down\nclose | scroll down a bit\nclose | go down\n");
        assert!(health(&bad).0 >= health(m).0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hindi_words_stay_whole() {
        let w = |s: &str| tokens(s).into_iter().map(|t| t.w).collect::<Vec<_>>();
        assert_eq!(w("वॉल्यूम कम करें।"), ["वॉल्यूम", "कम", "करें"]);
        assert_eq!(w("I'm done, OK?"), ["im", "done", "ok"]);
    }

    #[test]
    fn numbers() {
        assert_eq!(percent("put the volume at 65 percent"), Some(65));
        assert_eq!(percent("set the sound to half"), Some(50));
        assert_eq!(percent("raise it to fifty five percent"), Some(55));
        assert_eq!(percent("volume to 400"), None);
        assert_eq!(percent("volume between 20 and 40"), None);
    }
}
