//! Observation: capture the active display, downscale + JPEG, and read the
//! foreground window's UI Automation elements — in parallel.

use anyhow::{bail, Result};
use image::codecs::jpeg::JpegEncoder;
use image::{ImageBuffer, Rgba};
use windfall_core::prompt::Image;
use windfall_core::{Element, Mapping, Rect};
use windfall_win::capture::{self, Frame, Monitor};
use windfall_win::{desktop, uia, winlist, WindowInfo};

pub struct Snapshot {
    pub frame_hash: u64,
    pub grid: [u8; capture::GRID_LEN],
    pub region: Option<Rect>,
    pub image: Image,
    pub mapping: Mapping,
    pub monitor: Monitor,
    pub monitors: usize,
    pub target: Option<WindowInfo>,
    pub elements: Vec<Element>,
    pub excluded: Vec<WindowInfo>,
    pub uia_error: Option<String>,
}

pub fn encode(frame: &Frame, map: &Mapping, quality: u8) -> Result<Image> {
    encode_marked(frame, map, quality, &[])
}

/// 3x5 bitmap glyphs for digits 0-9 (each row is 3 bits, MSB left).
fn digit_glyph(d: u8) -> [u8; 5] {
    match d {
        0 => [0b111, 0b101, 0b101, 0b101, 0b111],
        1 => [0b010, 0b110, 0b010, 0b010, 0b111],
        2 => [0b111, 0b001, 0b111, 0b100, 0b111],
        3 => [0b111, 0b001, 0b111, 0b001, 0b111],
        4 => [0b101, 0b101, 0b111, 0b001, 0b001],
        5 => [0b111, 0b100, 0b111, 0b001, 0b111],
        6 => [0b111, 0b100, 0b111, 0b101, 0b111],
        7 => [0b111, 0b001, 0b010, 0b010, 0b010],
        8 => [0b111, 0b101, 0b111, 0b101, 0b111],
        _ => [0b111, 0b101, 0b111, 0b001, 0b111],
    }
}

/// Draw compact Set-of-Marks `#N` badges on up to 60 interactive, non-overlapping controls.
fn draw_som_badges(img: &mut image::RgbImage, elements: &[Element], map: &Mapping) {
    let (iw, ih) = (img.width() as i32, img.height() as i32);
    let img_rect = Rect::new(0, 0, iw, ih);
    let mut placed: Vec<Rect> = Vec::new();
    for e in elements {
        if placed.len() >= 60 {
            break;
        }
        if e.password {
            continue;
        }
        let interactive = matches!(
            e.role.as_str(),
            "btn" | "link" | "edit" | "chk" | "radio" | "combo" | "tab" | "mi" | "item" | "node" | "ocr"
        );
        if !interactive {
            continue;
        }
        let r = map.to_image_rect(&e.rect);
        let (cx, cy) = r.center();
        if r.w < 12 || r.h < 10 || r.intersect(&img_rect).is_empty() || !img_rect.contains(cx, cy) {
            continue;
        }
        let digits: Vec<u8> = e.id.to_string().bytes().map(|b| b - b'0').collect();
        let bw = (digits.len() as i32 * 4) + 3;
        let bh = 9;
        let bx = r.x.clamp(0, (iw - bw).max(0));
        let by = (r.y - bh + 2).max(0).min((ih - bh).max(0));
        let badge = Rect::new(bx, by, bw, bh);
        if placed.iter().any(|p| !p.intersect(&badge).is_empty()) {
            continue;
        }
        placed.push(badge);
        // Dark pill background with crisp teal border for readability on light or dark apps.
        for py in by..(by + bh).min(ih) {
            for px in bx..(bx + bw).min(iw) {
                let border = px == bx || px == bx + bw - 1 || py == by || py == by + bh - 1;
                let rgb = if border { [0u8, 210u8, 210u8] } else { [18u8, 22u8, 28u8] };
                img.put_pixel(px as u32, py as u32, image::Rgb(rgb));
            }
        }
        for (di, &d) in digits.iter().enumerate() {
            let glyph = digit_glyph(d);
            let gx = bx + 2 + di as i32 * 4;
            let gy = by + 2;
            for (ry, &row_bits) in glyph.iter().enumerate() {
                for rx in 0..3 {
                    if (row_bits >> (2 - rx)) & 1 != 0 {
                        let (px, py) = (gx + rx, gy + ry as i32);
                        if px >= 0 && py >= 0 && px < iw && py < ih {
                            img.put_pixel(px as u32, py as u32, image::Rgb([255, 255, 255]));
                        }
                    }
                }
            }
        }
    }
}

pub fn encode_marked(frame: &Frame, map: &Mapping, quality: u8, marks: &[Element]) -> Result<Image> {
    let Some(img) = ImageBuffer::<Rgba<u8>, _>::from_raw(frame.width(), frame.height(), frame.rgba.as_slice()) else {
        bail!("bad frame buffer");
    };
    let mut small = if map.image_w == frame.width() && map.image_h == frame.height() {
        let rgb: Vec<u8> = frame.rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
        image::RgbImage::from_raw(frame.width(), frame.height(), rgb).expect("rgb buffer")
    } else {
        let t = image::imageops::thumbnail(&img, map.image_w, map.image_h);
        image::DynamicImage::ImageRgba8(t).to_rgb8()
    };
    if !marks.is_empty() {
        draw_som_badges(&mut small, marks, map);
    }
    let mut out = Vec::with_capacity((map.image_w * map.image_h / 4) as usize);
    JpegEncoder::new_with_quality(&mut out, quality.clamp(30, 95)).encode_image(&small)?;
    Ok(Image { jpeg: out, width: small.width(), height: small.height() })
}

/// (window `switch` chose, foreground window right after the switch).
static PINNED: std::sync::Mutex<Option<(isize, isize)>> = std::sync::Mutex::new(None);

/// Keep acting in this window (set by `switch`) while a floating window or
/// Windfall itself holds the foreground. When the user brings another app to
/// the front, the pin is dropped and the foreground window counts again.
pub fn pin(hwnd: Option<isize>) {
    let fg = winlist::foreground().map(|w| w.hwnd).unwrap_or(0);
    *PINNED.lock().unwrap_or_else(|e| e.into_inner()) = hwnd.map(|h| (h, fg));
}

fn pinned() -> Option<WindowInfo> {
    let (h, fg_then) = (*PINNED.lock().unwrap_or_else(|e| e.into_inner()))?;
    let w = winlist::alive(h).then(|| winlist::info_of(h)).flatten().filter(|w| !w.rect.is_empty() && !winlist::is_minimized(w));
    let moved_on = winlist::foreground()
        .is_some_and(|f| f.hwnd != h && f.hwnd != fg_then && !f.is_windfall() && !winlist::is_floating(&f) && !f.title.is_empty());
    if w.is_none() || moved_on {
        *PINNED.lock().unwrap_or_else(|e| e.into_inner()) = None;
        return None;
    }
    w
}

/// The window to act in: the one `switch` chose; else the foreground window,
/// unless it is ours or a small always-on-top window (a Meet call or video
/// floating over the screen); else the topmost normal window.
///
/// While a task holds a window (Background mode), always that one.
pub fn target_window() -> Option<WindowInfo> {
    match crate::focus::now(front_window) {
        crate::focus::Now::In(w) => Some(w),
        crate::focus::Now::Lost => None,
        crate::focus::Now::Free => front_window(),
    }
}

fn front_window() -> Option<WindowInfo> {
    if let Some(w) = pinned() {
        return Some(w);
    }
    let behind = || winlist::top_windows().into_iter().find(|w| !winlist::is_floating(w));
    match winlist::foreground() {
        Some(w) if w.is_own() => behind(),
        Some(w) if !w.title.is_empty() && winlist::is_floating(&w) => behind().or(Some(w)),
        // A titled app window, or the desktop itself (Progman/WorkerW have no title).
        Some(w) if !w.title.is_empty() || w.class == "Progman" || w.class == "WorkerW" => Some(w),
        _ => behind(),
    }
}

/// One line naming the other open windows, so the model can `switch` to them.
pub fn other_windows(target: Option<&WindowInfo>, max: usize) -> String {
    let monitors = capture::monitors();
    let user = crate::focus::user_window().map(|w| w.hwnd);
    let mut out = Vec::new();
    for w in winlist::app_windows() {
        if target.is_some_and(|t| t.hwnd == w.hwnd) || w.title.eq_ignore_ascii_case("PopupHost") {
            continue;
        }
        let mut t: String = w.title.chars().take(50).collect();
        t = t.replace('"', "'");
        let tag = if winlist::is_minimized(&w) {
            " (minimized)".to_string()
        } else {
            let (cx, cy) = w.rect.center();
            let d = monitors.iter().find(|m| m.rect.contains(cx, cy)).unwrap_or(&monitors[0]).index;
            if winlist::is_floating(&w) {
                format!(" [D{d}] (floating on top)")
            } else {
                format!(" [D{d}]")
            }
        };
        let here = if user == Some(w.hwnd) { " (the user is working here)" } else { "" };
        out.push(format!("W{} {} \"{}\"{}{here}", winlist::number(&w), w.exe.trim_end_matches(".exe"), t, tag));
        if out.len() >= max {
            break;
        }
    }
    out.join("; ")
}

/// Display `n`, or an error that says which displays there are.
pub fn find_display(all: &[capture::Monitor], n: u32) -> Result<capture::Monitor> {
    match all.iter().copied().find(|m| m.index == n) {
        Some(m) => Ok(m),
        None if all.len() == 1 => bail!("there is no display {n}; this PC has one display"),
        None => bail!("there is no display {n}; this PC has displays 1 to {}", all.len()),
    }
}

/// "Display 1 of 2 (display 2 is on its left)": which display a picture shows
/// and where the others are. Just "Display 1 of 1" with a single one.
pub fn display_words(all: &[capture::Monitor], shown: u32) -> String {
    let mut s = format!("Display {shown} of {}", all.len());
    let Some(me) = all.iter().find(|m| m.index == shown) else { return s };
    let (mx, my) = me.rect.center();
    let others: Vec<String> = all
        .iter()
        .filter(|m| m.index != shown)
        .map(|m| {
            let (x, y) = m.rect.center();
            let side = if (x - mx).abs() >= (y - my).abs() {
                if x < mx { "on its left" } else { "on its right" }
            } else if y < my {
                "above it"
            } else {
                "below it"
            };
            format!("display {} is {side}", m.index)
        })
        .collect();
    if !others.is_empty() {
        s.push_str(&format!(" ({})", others.join(", ")));
    }
    s
}

pub struct ObserveOpts {
    pub monitor: Option<u32>,
    pub region: Option<Rect>,
    pub max_long_edge: u32,
    pub quality: u8,
    pub elements: bool,
    pub max_elements: usize,
    pub set_of_marks: bool,
    pub ocr_fallback: bool,
    /// When true and target window is occluded behind another app, try `PrintWindow` first.
    pub occluded_window: bool,
}

impl Default for ObserveOpts {
    fn default() -> Self {
        Self {
            monitor: None,
            region: None,
            max_long_edge: 1280,
            quality: 88,
            elements: true,
            max_elements: 120,
            set_of_marks: true,
            ocr_fallback: true,
            occluded_window: false,
        }
    }
}

pub fn observe(opts: &ObserveOpts) -> Result<Snapshot> {
    if desktop::secure_desktop_active() {
        bail!("secure_desktop: Windows is showing a UAC prompt or the lock screen");
    }
    crate::focus::follow();
    let fg_target = target_window();
    let monitors = capture::monitors();
    let monitor = match opts.monitor {
        Some(n) => find_display(&monitors, n)?,
        None => match &fg_target {
            Some(t) => {
                let (cx, cy) = t.rect.center();
                capture::monitor_at(cx, cy)
            }
            None => monitors[0],
        },
    };
    // If explicitly observing another monitor, inspect the topmost visible window on that monitor
    // (without changing `PINNED` or stealing focus) instead of returning empty UIA elements.
    let target = match opts.monitor {
        Some(_) => {
            let on_mon = fg_target.as_ref().is_some_and(|t| {
                let (cx, cy) = t.rect.center();
                monitor.rect.contains(cx, cy)
            });
            if on_mon {
                fg_target
            } else {
                winlist::top_windows()
                    .into_iter()
                    .find(|w| !winlist::is_floating(w) && {
                        let (cx, cy) = w.rect.center();
                        monitor.rect.contains(cx, cy)
                    })
                    .or(fg_target)
            }
        }
        None => fg_target,
    };
    let mut region = opts.region.map(|r| r.intersect(&monitor.rect)).filter(|r| !r.is_empty()).unwrap_or(monitor.rect);

    // UIA in parallel with capture.
    let uia_target = target.clone().filter(|_| opts.elements);
    let max = opts.max_elements;
    let uia_job = std::thread::spawn(move || uia_target.map(|t| uia::snapshot(t.hwnd, max)));

    // Per-window capture for occluded background targets (falls back to monitor BitBlt).
    let fg_hwnd = winlist::foreground().map(|w| w.hwnd).unwrap_or(0);
    let occluded = opts.occluded_window
        && opts.region.is_none()
        && target.as_ref().is_some_and(|t| t.hwnd != fg_hwnd && !winlist::is_minimized(t) && !t.rect.is_empty());
    let frame = if occluded {
        let t = target.as_ref().expect("target");
        match capture::capture_window(t.hwnd, t.rect) {
            Ok(f) => {
                region = t.rect;
                f
            }
            Err(_) => capture::capture(region)?,
        }
    } else {
        capture::capture(region)?
    };
    if frame.is_black() {
        let _ = uia_job.join();
        bail!("black_frame: the screen is black (display off, protected content or secure screen)");
    }
    let (grid, hash) = frame.grid_and_hash();
    let (mut elements, uia_error) = match uia_job.join() {
        Ok(Some(Ok(e))) => (e, None),
        Ok(Some(Err(e))) => (vec![], Some(e.to_string())),
        _ => (vec![], None),
    };
    // Built-in offline Windows OCR fallback when UIA exposes sparse or chrome-only controls
    // (e.g. Cap Editor, Spotify before activation, Blender OpenGL). Cache by (hwnd, region, hash)
    // so unchanged OpenGL frames skip re-running Windows OCR (~5 s -> < 200 ms).
    if opts.ocr_fallback && meaningful_control_count(&elements) < 5 && opts.elements {
        let start_id = elements.iter().map(|e| e.id).max().unwrap_or(0) + 1;
        let cache_key = (target.as_ref().map(|t| t.hwnd).unwrap_or(0), region, hash);
        let cached = OCR_CACHE.lock().unwrap_or_else(|e| e.into_inner()).as_ref().and_then(|(k, v)| {
            (*k == cache_key).then(|| {
                v.iter()
                    .enumerate()
                    .map(|(i, e)| {
                        let mut c = e.clone();
                        c.id = start_id + i as u32;
                        c
                    })
                    .collect::<Vec<_>>()
            })
        });
        if let Some(ocr_els) = cached {
            elements.extend(ocr_els);
        } else if let Ok(ocr_els) = windfall_win::ocr::as_elements(&frame, start_id, 60) {
            *OCR_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((cache_key, ocr_els.clone()));
            elements.extend(ocr_els);
        }
    }
    let excluded = winlist::capture_excluded_windows(region);
    let mapping = Mapping::fit(region, opts.max_long_edge);
    let marks = if opts.set_of_marks && opts.region.is_none() { elements.as_slice() } else { &[] };
    let image = encode_marked(&frame, &mapping, opts.quality, marks)?;
    Ok(Snapshot { frame_hash: hash, grid, region: opts.region.map(|_| region), image, mapping, monitor, monitors: monitors.len(), target, elements, excluded, uia_error })
}

/// Wait until the screen stops changing (two equal hashes 120 ms apart), up to `max_ms`.
pub fn settle(rect: Rect, max_ms: u64) -> Option<u64> {
    let start = std::time::Instant::now();
    let mut last = None;
    loop {
        let h = capture::capture(rect).ok().map(|f| f.hash());
        if h.is_some() && h == last {
            return h;
        }
        last = h;
        if start.elapsed().as_millis() as u64 >= max_ms {
            return last;
        }
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
}

/// Last offline OCR result keyed by `(hwnd, region, frame_hash)`.
type OcrCacheEntry = ((isize, Rect, u64), Vec<Element>);
static OCR_CACHE: std::sync::Mutex<Option<OcrCacheEntry>> = std::sync::Mutex::new(None);

/// Count UIA controls excluding standard window chrome and unnamed buttons/panes,
/// so custom-rendered apps (GPUI/Flutter/OpenGL) still trigger offline OCR fallback.
pub fn meaningful_control_count(els: &[Element]) -> usize {
    els.iter()
        .filter(|e| {
            let n = e.name.trim();
            if n.is_empty() && matches!(e.role.as_str(), "btn" | "pane" | "group" | "custom") {
                return false;
            }
            !(matches!(e.role.as_str(), "btn" | "mi")
                && matches!(n.to_ascii_lowercase().as_str(), "system" | "minimize" | "maximize" | "restore" | "close"))
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ocr_count_ignores_window_chrome_and_unnamed() {
        let mk = |role: &str, name: &str| Element { role: role.into(), name: name.into(), ..Default::default() };
        let cap_like = vec![
            mk("mi", "System"),
            mk("btn", "Minimize"),
            mk("btn", "Maximize"),
            mk("btn", "Close"),
            mk("btn", "Minimize"),
            mk("btn", "Maximize"),
            mk("btn", "Close"),
            mk("btn", ""),
            mk("btn", ""),
        ];
        assert_eq!(meaningful_control_count(&cap_like), 0);
        let normal = vec![mk("btn", "Save"), mk("btn", "Open"), mk("mi", "File"), mk("btn", "Minimize")];
        assert_eq!(meaningful_control_count(&normal), 3);
    }

    #[test]
    fn som_badges_render_and_skip_passwords() {
        let rect = Rect::new(0, 0, 320, 200);
        let frame = Frame { rect, rgba: vec![240; 320 * 200 * 4] };
        let map = Mapping::fit(rect, 320);
        let plain = encode(&frame, &map, 88).unwrap();
        let els = vec![
            Element { id: 1, role: "btn".into(), name: "Save".into(), rect: Rect::new(40, 40, 80, 30), enabled: true, ..Default::default() },
            Element { id: 2, role: "edit".into(), name: "Password".into(), rect: Rect::new(150, 40, 80, 30), password: true, enabled: true, ..Default::default() },
        ];
        let marked = encode_marked(&frame, &map, 88, &els).unwrap();
        assert_ne!(plain.jpeg, marked.jpeg);
    }

    #[test]
    fn som_badges_skip_offscreen_elements() {
        let rect = Rect::new(-1920, 0, 320, 200);
        let frame = Frame { rect, rgba: vec![240; 320 * 200 * 4] };
        let map = Mapping::fit(rect, 320);
        let plain = encode(&frame, &map, 88).unwrap();
        let els = vec![
            Element { id: 1, role: "btn".into(), name: "OnOtherMonitor".into(), rect: Rect::new(100, 40, 80, 30), enabled: true, ..Default::default() },
        ];
        let marked = encode_marked(&frame, &map, 88, &els).unwrap();
        assert_eq!(plain.jpeg, marked.jpeg);
    }
}
