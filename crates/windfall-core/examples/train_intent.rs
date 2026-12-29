//! Trains Windfall's own request model (`src/intent.rs`) in under a minute:
//!   cargo run --release -p windfall-core --example train_intent -- with FOLDER
//! Reads `intent/train.txt` and `slots.txt`, writes `intent/model.bin`, and
//! prints the results on phrases it never trained on. Same input, same model.

use std::collections::HashMap;
use windfall_core::intent::{features, score, slot_features, takes_slot, tokens, Model, DIM, INTENTS, SLOT_DIM};

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) % n.max(1) as u64) as usize
    }
}

/// One random reading of a pattern. Names are wrapped in \u{1} … \u{2}.
fn expand(p: &str, slots: &HashMap<&str, Vec<&str>>, r: &mut Rng) -> String {
    let cs: Vec<char> = p.chars().collect();
    let mut i = 0;
    let s = seq(&cs, &mut i, slots, r);
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn seq(c: &[char], i: &mut usize, slots: &HashMap<&str, Vec<&str>>, r: &mut Rng) -> String {
    let mut options = vec![String::new()];
    while *i < c.len() {
        let ch = c[*i];
        *i += 1;
        match ch {
            '(' => {
                let s = seq(c, i, slots, r);
                options.last_mut().unwrap().push_str(&s);
            }
            '[' => {
                let s = seq(c, i, slots, r);
                if r.below(2) == 0 {
                    options.last_mut().unwrap().push_str(&s);
                }
            }
            ')' | ']' => break,
            '|' => options.push(String::new()),
            '<' => {
                let end = *i + c[*i..].iter().position(|x| *x == '>').expect("closing >");
                let name: String = c[*i..end].iter().collect();
                *i = end + 1;
                let s = match name.as_str() {
                    "n" => r.below(101).to_string(),
                    _ => {
                        let v = &slots[name.as_str()];
                        format!("\u{1}{}\u{2}", v[r.below(v.len())])
                    }
                };
                options.last_mut().unwrap().push_str(&s);
            }
            ch => options.last_mut().unwrap().push(ch),
        }
    }
    let k = r.below(options.len());
    options.swap_remove(k)
}

/// A slip of the finger or a misheard letter, outside names.
fn typo(s: &str, r: &mut Rng) -> String {
    let mut cs: Vec<char> = s.chars().collect();
    let i = r.below(cs.len());
    if cs.len() < 8 || !cs[i].is_alphabetic() || s.contains('\u{1}') {
        return s.into();
    }
    match r.below(3) {
        0 => {
            cs.remove(i);
        }
        1 if i + 1 < cs.len() && cs[i + 1].is_alphabetic() => cs.swap(i, i + 1),
        _ => cs.insert(i, cs[i]),
    }
    cs.into_iter().collect()
}

/// What Windfall does with a request, as text.
fn whole(said: &str) -> String {
    use windfall_core::{instant, intent};
    let c = (640, 360);
    let join = |v: Vec<windfall_core::command::Command>| v.iter().map(|c| c.to_string()).collect::<Vec<_>>().join("; ");
    match intent::understand(said, c) {
        Some(v) => join(v),
        None => instant::named_press(said).or_else(|| intent::own_press(said)).map_or("none".into(), |n| format!("click {n}")),
    }
}

struct Sample {
    x: Vec<u32>,
    y: usize,
    weight: f32,
}

fn train_words(data: &[Sample], epochs: usize, r: &mut Rng) -> Vec<f32> {
    let k = INTENTS.len();
    let (mut w, mut g) = (vec![0f32; k * DIM], vec![1e-6f32; k * DIM]);
    let mut order: Vec<usize> = (0..data.len()).collect();
    let mut z = vec![0f32; k];
    for _ in 0..epochs {
        for i in (1..order.len()).rev() {
            order.swap(i, r.below(i + 1));
        }
        for &n in &order {
            let s = &data[n];
            let norm = 1.0 / (s.x.len() as f32).sqrt();
            for (c, z) in z.iter_mut().enumerate() {
                *z = s.x.iter().map(|h| w[c * DIM + *h as usize]).sum::<f32>() * norm;
            }
            let top = z.iter().cloned().fold(f32::MIN, f32::max);
            let sum: f32 = z.iter().map(|v| (v - top).exp()).sum();
            for c in 0..k {
                // Aim a little below certain, so its confidence stays honest.
                let want = if c == s.y { 0.95 } else { 0.05 / (k - 1) as f32 };
                let e = ((z[c] - top).exp() / sum - want) * norm * s.weight;
                for h in &s.x {
                    let j = c * DIM + *h as usize;
                    let d = e + 2e-5 * w[j];
                    g[j] += d * d;
                    w[j] -= 0.25 * d / g[j].sqrt();
                }
            }
        }
    }
    w
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `-- learn PHRASE COMMAND`, `-- wrong PHRASE`: as Windfall does it in use.
    // Set WINDFALL_DATA_DIR to try it without touching your own lessons.
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["learn", said, line] => {
            let c = windfall_core::parse_line(line).expect("a command");
            return println!("learned: {:?}", windfall_core::intent::learn(said, &[c]));
        }
        ["wrong", said] => return println!("left to the planner: {}", windfall_core::intent::unlearn(said)),
        _ => {}
    }
    // `-- run FILE...`: phrases of `commands | phrase`, start to finish.
    if args.first().is_some_and(|a| a == "run") {
        for f in &args[1..] {
            let lines: Vec<(String, String)> = std::fs::read_to_string(f).unwrap().lines().filter(|l| !l.starts_with('#')).filter_map(|l| l.rsplit_once(" | ")).map(|(a, b)| (a.into(), b.into())).collect();
            let (mut right, mut asked, mut wrong) = (0, 0, 0);
            for (want, said) in &lines {
                let got = whole(said);
                let same = got.to_lowercase() == want.to_lowercase();
                match (same, got.as_str()) {
                    (true, _) => right += 1,
                    (_, "none") => asked += 1,
                    _ => wrong += 1,
                }
                if !same && std::env::var_os("SHOW").is_some() {
                    println!("    {} {said:?}: wanted {want}, got {got}", if got == "none" { "passed" } else { "WRONG " });
                }
            }
            println!("{f}: {right} of {} right; {asked} passed to the planner; {wrong} WRONG", lines.len());
        }
        return;
    }
    // `-- check MODEL FILE...`: score a model on files of `intent | phrase`.
    if args.first().is_some_and(|a| a == "check") {
        let m = Model::from_bytes(&std::fs::read(&args[1]).unwrap()).expect("a model of this version");
        for f in &args[2..] {
            let text = std::fs::read_to_string(f).unwrap();
            let lines = windfall_core::intent::check_lines(&text);
            let one = lines.iter().filter(|l| l.0 != "other").count();
            let (right, passed, wrong) = score(&m, &text);
            let done = right + passed.len() + wrong.len() - lines.len();
            assert_eq!(done, 0);
            let name = std::path::Path::new(f).file_stem().unwrap().to_string_lossy();
            println!("{name}: {} phrases; commands understood {} of {one}; wrong actions {}", lines.len(), one - passed.len() - wrong.iter().filter(|w| !w.contains("wanted other")).count(), wrong.len());
            if std::env::var_os("SHOW").is_some() {
                wrong.iter().take(60).for_each(|w| println!("    wrong  {w}"));
                passed.iter().take(40).for_each(|w| println!("    passed {w}"));
            }
        }
        return;
    }
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("intent");
    let text = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap().replace("\r\n", "\n");
    let (train, slot_file) = (text("train.txt"), text("slots.txt"));
    let slots: HashMap<&str, Vec<&str>> = slot_file.lines().filter_map(|l| l.split_once(": ")).map(|(k, v)| (k, v.split(", ").collect())).collect();
    let patterns: Vec<(usize, &str)> = train
        .lines()
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.split_once(" | "))
        .map(|(i, p)| (INTENTS.iter().position(|x| *x == i.trim()).unwrap_or_else(|| panic!("unknown intent {i}")), p.trim()))
        .collect();

    let mut r = Rng(0x57_494e_4446);
    let (mut data, mut words) = (Vec::new(), Vec::new());
    for (y, p) in &patterns {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..160 {
            let mut s = expand(p, &slots, &mut r);
            if r.below(12) == 0 {
                s = typo(&s, &mut r);
            }
            if s.is_empty() || !seen.insert(s.clone()) {
                continue;
            }
            // Where the name is, then the phrase without the marks.
            let marks = s.find('\u{1}').zip(s.find('\u{2}')).map(|(a, b)| (a, b - 1));
            let clean = s.replace(['\u{1}', '\u{2}'], "");
            let t = tokens(&clean);
            if t.is_empty() {
                continue;
            }
            if let Some((a, b)) = marks.filter(|_| takes_slot(INTENTS[*y])) {
                for i in 0..t.len() {
                    words.push((slot_features(&t, i, *y, r.below(3) > 0), t[i].at.0 >= a && t[i].at.1 <= b));
                }
            }
            data.push(Sample { x: features(&t, true), y: *y, weight: 1.0 });
            // The ideas alone must do too, for wordings and languages it has not seen.
            if r.below(2) == 0 {
                data.push(Sample { x: features(&t, false), y: *y, weight: 1.0 });
            }
        }
    }
    // `-- with FOLDER`: also the public phrases that intent/prepare.py made.
    let extra = args.iter().position(|a| a == "with").map(|i| std::fs::read_to_string(std::path::Path::new(&args[i + 1]).join("train.txt")).unwrap());
    match &extra {
        Some(e) => {
            for (want, said) in windfall_core::intent::check_lines(e) {
                let y = INTENTS.iter().position(|x| Some(*x) == want.split(' ').next()).expect("known intent");
                let t = tokens(&said);
                if !t.is_empty() {
                    data.push(Sample { x: features(&t, true), y, weight: 1.0 });
                }
            }
        }
        None => println!("NOTE: without the public phrases (see intent/prepare.py) the model is weaker on real speech"),
    }
    // Every intent counts the same, however many phrases it has; `other` is
    // many things at once, with most of the phrases.
    let mut count = vec![0usize; INTENTS.len()];
    data.iter().for_each(|s| count[s.y] += 1);
    let mean = data.len() as f32 / INTENTS.len() as f32;
    data.iter_mut().for_each(|s| s.weight = (mean / count[s.y] as f32).clamp(0.3, 4.0) * if s.y == 0 { 0.4 } else { 1.0 });
    if let Some(i) = count.iter().position(|c| *c == 0) {
        panic!("no phrases for {}", INTENTS[i]);
    }

    let started = std::time::Instant::now();
    let w = train_words(&data, 12, &mut r);
    let mut sw = vec![0f32; SLOT_DIM];
    for _ in 0..8 {
        for i in (1..words.len()).rev() {
            words.swap(i, r.below(i + 1));
        }
        for (x, y) in &words {
            let z: f32 = x.iter().map(|h| sw[*h as usize]).sum();
            let e = 1.0 / (1.0 + (-z).exp()) - f32::from(*y as u8);
            x.iter().for_each(|h| sw[*h as usize] -= 0.05 * (e + 1e-4 * sw[*h as usize]));
        }
    }
    let m = Model { weights: w, slot: sw };
    let bytes = m.to_bytes();
    let m = Model::from_bytes(&bytes).unwrap();
    std::fs::write(dir.join("model.bin"), &bytes).unwrap();
    if args.iter().any(|a| a == "unknown") {
        let mut n: HashMap<String, usize> = HashMap::new();
        for (_, p) in &patterns {
            for t in tokens(&p.replace(['<', '>'], " ")) {
                if windfall_core::intent::idea(&t.w).is_none() {
                    *n.entry(t.w).or_default() += 1;
                }
            }
        }
        let mut n: Vec<_> = n.into_iter().filter(|x| x.1 > 1).collect();
        n.sort_by(|a, b| b.1.cmp(&a.1));
        println!("words without an idea: {}", n.iter().map(|(w, c)| format!("{w} {c}")).collect::<Vec<_>>().join(", "));
    }
    println!("{} phrases from {} patterns, {:.1} s, model {} KB", data.len(), patterns.len(), started.elapsed().as_secs_f32(), bytes.len() / 1024);
    // `-- say FILE`: what it would do for each line of a file, and how fast.
    if let Some(f) = std::env::args().skip_while(|a| a != "say").nth(1) {
        let lines = std::fs::read_to_string(f).unwrap();
        let (mut n, mut fixed, t) = (0, 0, std::time::Instant::now());
        for l in lines.lines().filter(|l| !l.trim().is_empty()) {
            n += 1;
            let old = windfall_core::instant::match_instant(l, (0, 0)).is_some();
            fixed += old as usize;
            if let Some(c) = windfall_core::intent::match_own(l, (0, 0)).filter(|_| !old) {
                println!("  {l:?} -> {}", c.iter().map(|c| c.to_string()).collect::<Vec<_>>().join("; "));
            }
        }
        println!("{n} lines, {fixed} by fixed phrases, {:.3} ms each", t.elapsed().as_secs_f64() * 1000.0 / n.max(1) as f64);
        return;
    }
    // `-- final` also shows the final check; leave it out while choosing things.
    let files: &[&str] = if std::env::args().any(|a| a == "final") { &["dev.txt", "test.txt"] } else { &["dev.txt"] };
    for f in files {
        let (right, passed, wrong) = score(&m, &text(f));
        println!("\n{f}: {right} right, {} handed to the planner, {} WRONG", passed.len(), wrong.len());
        wrong.iter().for_each(|l| println!("  wrong   {l}"));
        passed.iter().for_each(|l| println!("  passed  {l}"));
    }
}
