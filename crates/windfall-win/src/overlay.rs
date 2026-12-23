//! The on-screen companion: a click-through, topmost, capture-excluded window
//! over the whole virtual desktop. It shows where the agent is about to act,
//! the agent's status, and Guide-mode drawings. Colour-keyed (magenta =
//! transparent), drawn with plain GDI.

use crate::capture::virtual_screen;
use crate::wide;
use parking_lot::Mutex;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use windfall_core::Rect;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

const KEY: COLORREF = COLORREF(0x00FF00FF); // magenta
const ACCENT: COLORREF = COLORREF(0x00F0A030); // BGR: a warm blue
const WARN: COLORREF = COLORREF(0x003050F0); // orange-red
const WM_REFRESH: u32 = WM_APP + 1;

#[derive(Debug, Clone)]
pub enum Shape {
    /// Where the agent acts or points.
    Marker { x: i32, y: i32, label: String, warn: bool },
    Box { rect: Rect, label: String },
    Arrow { x1: i32, y1: i32, x2: i32, y2: i32, label: String },
    /// A circle or ellipse inscribed in `rect` (equal sides make a true circle).
    Ellipse { rect: Rect, label: String },
    /// A freehand stroke through screen points, smoothed into a curve.
    Path { points: Vec<(i32, i32)>, label: String },
}

/// Catmull-Rom through the points, as Bezier control points for PolyBezier:
/// the curve passes through every point the model gave, without corners.
pub fn smooth(points: &[(i32, i32)]) -> Vec<(i32, i32)> {
    if points.len() < 3 {
        return points.to_vec();
    }
    let p = |i: isize| {
        let i = i.clamp(0, points.len() as isize - 1) as usize;
        (points[i].0 as f64, points[i].1 as f64)
    };
    let mut out = vec![points[0]];
    for i in 0..points.len() as isize - 1 {
        let (p0, p1, p2, p3) = (p(i - 1), p(i), p(i + 1), p(i + 2));
        let c1 = (p1.0 + (p2.0 - p0.0) / 6.0, p1.1 + (p2.1 - p0.1) / 6.0);
        let c2 = (p2.0 - (p3.0 - p1.0) / 6.0, p2.1 - (p3.1 - p1.1) / 6.0);
        for q in [c1, c2, p2] {
            out.push((q.0.round() as i32, q.1.round() as i32));
        }
    }
    out
}

struct Item {
    shape: Shape,
    until: Option<Instant>,
}

static ITEMS: Mutex<Vec<Item>> = Mutex::new(Vec::new());
static STATUS: Mutex<Option<String>> = Mutex::new(None);
static HWND_VAL: AtomicIsize = AtomicIsize::new(0);
static STARTED: OnceLock<()> = OnceLock::new();

fn refresh() {
    let h = HWND_VAL.load(Ordering::SeqCst);
    if h != 0 {
        unsafe {
            let _ = PostMessageW(Some(HWND(h as *mut _)), WM_REFRESH, WPARAM(0), LPARAM(0));
        }
    }
}

/// Start the overlay thread (idempotent).
pub fn start() {
    STARTED.get_or_init(|| {
        std::thread::Builder::new().name("windfall-overlay".into()).spawn(run).ok();
    });
}

/// Show a shape. `ttl` None keeps it until `clear`.
pub fn show(shape: Shape, ttl: Option<Duration>) {
    start();
    ITEMS.lock().push(Item { shape, until: ttl.map(|d| Instant::now() + d) });
    refresh();
}

pub fn clear() {
    ITEMS.lock().clear();
    refresh();
}

/// The status pill ("Thinking…", "Clicking Save", None to hide).
pub fn status(text: Option<&str>) {
    start();
    *STATUS.lock() = text.map(str::to_string);
    refresh();
}

pub fn hwnd() -> Option<isize> {
    let h = HWND_VAL.load(Ordering::SeqCst);
    (h != 0).then_some(h)
}

fn run() {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class = wide("WindfallOverlay");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(class.as_ptr()),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let v = virtual_screen();
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            PCWSTR(class.as_ptr()),
            PCWSTR(wide("Windfall overlay").as_ptr()),
            WS_POPUP,
            v.x,
            v.y,
            v.w,
            v.h,
            None,
            None,
            Some(hinst.into()),
            None,
        ) else {
            return;
        };
        let _ = SetLayeredWindowAttributes(hwnd, KEY, 0, LWA_COLORKEY);
        if SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_err() {
            tracing::warn!("overlay WDA_EXCLUDEFROMCAPTURE failed; Windfall markers may appear in screenshots");
        }
        HWND_VAL.store(hwnd.0 as isize, Ordering::SeqCst);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        SetTimer(Some(hwnd), 1, 250, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER | WM_REFRESH => {
            // Expire old shapes; skip repainting & z-order thrash when idle.
            let now = Instant::now();
            let (before_len, after_len) = {
                let mut items = ITEMS.lock();
                let b = items.len();
                items.retain(|i| i.until.map(|u| u > now).unwrap_or(true));
                (b, items.len())
            };
            let has_status = STATUS.lock().is_some();
            if msg == WM_REFRESH || before_len != after_len || after_len > 0 || has_status {
                let v = virtual_screen();
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), v.x, v.y, v.w, v.h, SWP_NOACTIVATE);
                let _ = InvalidateRect(Some(hwnd), None, true);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            paint(hdc, hwnd);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn text(hdc: HDC, x: i32, y: i32, s: &str, color: COLORREF) {
    if s.is_empty() {
        return;
    }
    let w: Vec<u16> = s.encode_utf16().collect();
    let mut r = RECT { left: x, top: y, right: x + 2000, bottom: y + 200 };
    let mut size = RECT { left: x, top: y, right: x + 600, bottom: y + 200 };
    let mut wc = w.clone();
    DrawTextW(hdc, &mut wc, &mut size, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
    let pad = 6;
    let bg = CreateSolidBrush(COLORREF(0x00202020));
    let pill = RECT { left: size.left - pad, top: size.top - pad / 2, right: size.right + pad, bottom: size.bottom + pad / 2 };
    FillRect(hdc, &pill, bg);
    let _ = DeleteObject(bg.into());
    SetTextColor(hdc, color);
    SetBkMode(hdc, TRANSPARENT);
    r.right = size.right;
    r.bottom = size.bottom;
    let mut wc = w;
    DrawTextW(hdc, &mut wc, &mut r, DT_SINGLELINE | DT_NOPREFIX);
}

unsafe fn paint(hdc: HDC, hwnd: HWND) {
    let mut rc = RECT::default();
    let _ = GetClientRect(hwnd, &mut rc);
    let key = CreateSolidBrush(KEY);
    FillRect(hdc, &rc, key);
    let _ = DeleteObject(key.into());
    let v = virtual_screen();
    let font = CreateFontW(22, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, NONANTIALIASED_QUALITY, 0, PCWSTR(wide("Segoe UI").as_ptr()));
    let old_font = SelectObject(hdc, font.into());
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    let items: Vec<Shape> = ITEMS.lock().iter().map(|i| i.shape.clone()).collect();
    for s in items {
        match s {
            Shape::Marker { x, y, label, warn } => {
                let (x, y) = (x - v.x, y - v.y);
                let color = if warn { WARN } else { ACCENT };
                let pen = CreatePen(PS_SOLID, 4, color);
                let op = SelectObject(hdc, pen.into());
                let _ = Ellipse(hdc, x - 18, y - 18, x + 18, y + 18);
                let _ = Ellipse(hdc, x - 4, y - 4, x + 4, y + 4);
                SelectObject(hdc, op);
                let _ = DeleteObject(pen.into());
                text(hdc, x + 24, y - 12, &label, COLORREF(0x00FFFFFF));
            }
            Shape::Box { rect, label } => {
                let pen = CreatePen(PS_SOLID, 3, ACCENT);
                let op = SelectObject(hdc, pen.into());
                let (x, y) = (rect.x - v.x, rect.y - v.y);
                let _ = Rectangle(hdc, x, y, x + rect.w, y + rect.h);
                SelectObject(hdc, op);
                let _ = DeleteObject(pen.into());
                text(hdc, x, (y - 30).max(0), &label, COLORREF(0x00FFFFFF));
            }
            Shape::Arrow { x1, y1, x2, y2, label } => {
                let pen = CreatePen(PS_SOLID, 4, ACCENT);
                let op = SelectObject(hdc, pen.into());
                let (ax, ay, bx, by) = (x1 - v.x, y1 - v.y, x2 - v.x, y2 - v.y);
                let _ = MoveToEx(hdc, ax, ay, None);
                let _ = LineTo(hdc, bx, by);
                // Arrow head.
                let ang = ((by - ay) as f64).atan2((bx - ax) as f64);
                for d in [2.6f64, -2.6] {
                    let hx = bx + (18.0 * (ang + d).cos()) as i32;
                    let hy = by + (18.0 * (ang + d).sin()) as i32;
                    let _ = MoveToEx(hdc, bx, by, None);
                    let _ = LineTo(hdc, hx, hy);
                }
                SelectObject(hdc, op);
                let _ = DeleteObject(pen.into());
                text(hdc, ax + 8, ay + 8, &label, COLORREF(0x00FFFFFF));
            }
            Shape::Ellipse { rect, label } => {
                let pen = CreatePen(PS_SOLID, 4, ACCENT);
                let op = SelectObject(hdc, pen.into());
                let (x, y) = (rect.x - v.x, rect.y - v.y);
                let _ = Ellipse(hdc, x, y, x + rect.w, y + rect.h);
                SelectObject(hdc, op);
                let _ = DeleteObject(pen.into());
                text(hdc, x + rect.w / 2 - 20, (y - 30).max(0), &label, COLORREF(0x00FFFFFF));
            }
            Shape::Path { points, label } => {
                if points.len() < 2 {
                    continue;
                }
                let pen = CreatePen(PS_SOLID, 4, ACCENT);
                let op = SelectObject(hdc, pen.into());
                let pts: Vec<POINT> = smooth(&points).iter().map(|&(x, y)| POINT { x: x - v.x, y: y - v.y }).collect();
                if points.len() < 3 {
                    let _ = Polyline(hdc, &pts);
                } else {
                    let _ = PolyBezier(hdc, &pts);
                }
                SelectObject(hdc, op);
                let _ = DeleteObject(pen.into());
                let (lx, ly) = (points[0].0 - v.x, points[0].1 - v.y);
                text(hdc, lx + 8, (ly - 30).max(0), &label, COLORREF(0x00FFFFFF));
            }
        }
    }
    if let Some(s) = STATUS.lock().clone() {
        // Bottom centre of the primary monitor, measured with DT_CALCRECT.
        let m = crate::capture::monitors()[0].rect;
        let msg = format!("Windfall · {s}   (Esc Esc to stop)");
        let mut wmsg: Vec<u16> = msg.encode_utf16().collect();
        let mut box_r = RECT { left: 0, top: 0, right: m.w.max(200), bottom: 200 };
        DrawTextW(hdc, &mut wmsg, &mut box_r, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
        let tw = box_r.right - box_r.left;
        let x = (m.x - v.x + (m.w - tw) / 2).max(m.x - v.x + 8);
        let y = m.y - v.y + m.h - 90;
        text(hdc, x, y, &msg, COLORREF(0x0080E0FF));
    }
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old_font);
    let _ = DeleteObject(font.into());
}

#[cfg(test)]
mod tests {
    use super::smooth;

    #[test]
    fn smooth_passes_through_every_point() {
        let pts = [(0, 0), (10, 20), (30, 5), (50, 40)];
        let b = smooth(&pts);
        // PolyBezier needs 3n+1 points; every third one is an original point.
        assert_eq!(b.len(), 3 * (pts.len() - 1) + 1);
        for (i, p) in pts.iter().enumerate() {
            assert_eq!(b[i * 3], *p);
        }
        assert_eq!(smooth(&[(1, 1), (2, 2)]), vec![(1, 1), (2, 2)]);
    }
}
