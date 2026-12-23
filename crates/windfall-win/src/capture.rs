//! Screen capture with GDI (BitBlt from the screen DC). Simple, works on every
//! Windows 10/11 desktop including multi-monitor and negative origins. Our own
//! windows use WDA_EXCLUDEFROMCAPTURE, so they never appear in frames.

use anyhow::{bail, Result};
use windfall_core::Rect;
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC,
    GetDIBits, GetMonitorInfoW, ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT,
    DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, HMONITOR, MONITORINFO, SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Monitor {
    /// 1-based, primary first.
    pub index: u32,
    pub rect: Rect,
    pub primary: bool,
}

pub fn virtual_screen() -> Rect {
    unsafe {
        Rect::new(
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    }
}

unsafe extern "system" fn monitor_proc(hm: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
    let list = &mut *(data.0 as *mut Vec<Monitor>);
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    if GetMonitorInfoW(hm, &mut mi).as_bool() {
        let r = mi.rcMonitor;
        list.push(Monitor {
            index: 0,
            rect: Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top),
            primary: mi.dwFlags & 1 != 0,
        });
    }
    true.into()
}

/// All monitors, primary first, then left to right.
pub fn monitors() -> Vec<Monitor> {
    let mut list: Vec<Monitor> = Vec::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(monitor_proc), LPARAM(&mut list as *mut _ as isize));
    }
    list.sort_by_key(|m| (!m.primary, m.rect.x, m.rect.y));
    for (i, m) in list.iter_mut().enumerate() {
        m.index = i as u32 + 1;
    }
    if list.is_empty() {
        list.push(Monitor { index: 1, rect: virtual_screen(), primary: true });
    }
    list
}

/// The monitor containing a point (or the primary).
pub fn monitor_at(x: i32, y: i32) -> Monitor {
    let all = monitors();
    all.iter().copied().find(|m| m.rect.contains(x, y)).unwrap_or(all[0])
}

/// A captured region, top-down RGBA.
#[derive(Clone)]
pub struct Frame {
    pub rect: Rect,
    pub rgba: Vec<u8>,
}

/// Compact diff between two 32×18 luma grids.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisualDiff {
    pub changed_cells: usize,
    pub changed_pct: f32,
    /// Bounding box of changed cells in screenshot coordinates, if any.
    pub bbox: Option<Rect>,
}

pub const GRID_W: usize = 32;
pub const GRID_H: usize = 18;
pub const GRID_LEN: usize = GRID_W * GRID_H;

/// Compare two 32×18 luma grids (cell delta >= 12 ignores tiny compression/caret noise).
pub fn diff_grids(before: &[u8; GRID_LEN], after: &[u8; GRID_LEN], img_w: u32, img_h: u32) -> VisualDiff {
    diff_grids_roi(before, after, img_w, img_h, None)
}

/// Compare two 32×18 luma grids, optionally restricted to cell box `(x0, y0, x1, y1)`
/// (exclusive upper bounds) so background activity outside a focused window is ignored.
pub fn diff_grids_roi(
    before: &[u8; GRID_LEN],
    after: &[u8; GRID_LEN],
    img_w: u32,
    img_h: u32,
    roi: Option<(usize, usize, usize, usize)>,
) -> VisualDiff {
    let (rx0, ry0, rx1, ry1) = roi.unwrap_or((0, 0, GRID_W, GRID_H));
    let (rx0, ry0, rx1, ry1) = (rx0.min(GRID_W), ry0.min(GRID_H), rx1.min(GRID_W), ry1.min(GRID_H));
    let total = (rx1.saturating_sub(rx0) * ry1.saturating_sub(ry0)).max(1);
    let mut changed = 0usize;
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (GRID_W, GRID_H, 0usize, 0usize);
    for cy in ry0..ry1 {
        for cx in rx0..rx1 {
            let idx = cy * GRID_W + cx;
            if before[idx].abs_diff(after[idx]) >= 12 {
                changed += 1;
                min_x = min_x.min(cx);
                min_y = min_y.min(cy);
                max_x = max_x.max(cx);
                max_y = max_y.max(cy);
            }
        }
    }
    let bbox = (changed > 0).then(|| {
        let x0 = (min_x as u32 * img_w / GRID_W as u32) as i32;
        let y0 = (min_y as u32 * img_h / GRID_H as u32) as i32;
        let x1 = (((max_x + 1) as u32 * img_w + GRID_W as u32 - 1) / GRID_W as u32).min(img_w) as i32;
        let y1 = (((max_y + 1) as u32 * img_h + GRID_H as u32 - 1) / GRID_H as u32).min(img_h) as i32;
        Rect::new(x0, y0, (x1 - x0).max(1), (y1 - y0).max(1))
    });
    VisualDiff {
        changed_cells: changed,
        changed_pct: changed as f32 * 100.0 / total as f32,
        bbox,
    }
}

impl Frame {
    pub fn width(&self) -> u32 {
        self.rect.w as u32
    }
    pub fn height(&self) -> u32 {
        self.rect.h as u32
    }

    /// Compute the 32×18 average luma grid and perceptual hash in a single pass.
    pub fn grid_and_hash(&self) -> ([u8; GRID_LEN], u64) {
        let (w, h) = (self.rect.w.max(1) as usize, self.rect.h.max(1) as usize);
        let mut grid = [0u8; GRID_LEN];
        let mut acc = 0xcbf29ce484222325u64;
        for cy in 0..GRID_H {
            for cx in 0..GRID_W {
                let (x0, x1) = (cx * w / GRID_W, ((cx + 1) * w / GRID_W).max(cx * w / GRID_W + 1));
                let (y0, y1) = (cy * h / GRID_H, ((cy + 1) * h / GRID_H).max(cy * h / GRID_H + 1));
                let mut sum = 0u64;
                let mut n = 0u64;
                // Sample every 4th pixel in the cell.
                let mut y = y0;
                while y < y1.min(h) {
                    let mut x = x0;
                    while x < x1.min(w) {
                        let i = (y * w + x) * 4;
                        let p = &self.rgba[i..i + 3];
                        sum += (p[0] as u64 * 3 + p[1] as u64 * 6 + p[2] as u64) / 10;
                        n += 1;
                        x += 4;
                    }
                    y += 4;
                }
                let avg = (sum / n.max(1)).min(255) as u8;
                grid[cy * GRID_W + cx] = avg;
                let q = (avg >> 4) as u64; // 16 levels: a caret blink stays in its bucket
                acc ^= q;
                acc = acc.wrapping_mul(0x100000001b3);
            }
        }
        (grid, acc)
    }

    /// Cheap perceptual-ish hash: a 32×18 grid of averaged luma, quantised.
    /// Ignores tiny changes such as a blinking caret.
    pub fn hash(&self) -> u64 {
        self.grid_and_hash().1
    }

    /// Almost entirely black: secure desktop, display off, or protected content.
    /// Threshold is 0.05% so dark-themed 4K terminals with sparse text stay valid.
    pub fn is_black(&self) -> bool {
        let step = (self.rgba.len() / 4 / 4096).max(1) * 4;
        let mut bright = 0;
        let mut total = 0;
        let mut i = 0;
        while i + 2 < self.rgba.len() {
            total += 1;
            if self.rgba[i] > 16 || self.rgba[i + 1] > 16 || self.rgba[i + 2] > 16 {
                bright += 1;
            }
            i += step;
        }
        total > 0 && bright * 2000 < total
    }
}

struct ScreenDc(HDC);
impl Drop for ScreenDc {
    fn drop(&mut self) {
        unsafe {
            ReleaseDC(None, self.0);
        }
    }
}

struct MemDc(HDC);
impl Drop for MemDc {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.0);
        }
    }
}

struct BmpGuard(HBITMAP);
impl Drop for BmpGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.0.into());
        }
    }
}

struct SelectGuard(HDC, HGDIOBJ);
impl Drop for SelectGuard {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.0, self.1);
        }
    }
}

fn read_dib(mem: HDC, bmp: HBITMAP, rect: Rect) -> Result<Vec<u8>> {
    let bytes = (rect.w as usize)
        .checked_mul(rect.h as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| anyhow::anyhow!("capture buffer overflow"))?;
    let mut bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: rect.w,
            biHeight: -rect.h, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut buf = vec![0u8; bytes];
    let lines = unsafe { GetDIBits(mem, bmp, 0, rect.h as u32, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS) };
    if lines != rect.h {
        bail!("GetDIBits returned {lines}/{} lines", rect.h);
    }
    // BGRA → RGBA, alpha opaque.
    for px in buf.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }
    Ok(buf)
}

/// Capture a physical-pixel region of the virtual desktop.
pub fn capture(rect: Rect) -> Result<Frame> {
    let rect = rect.intersect(&virtual_screen());
    if rect.is_empty() {
        bail!("empty capture region");
    }
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            bail!("GetDC failed (no interactive desktop?)");
        }
        let _screen = ScreenDc(screen);
        let mem = CreateCompatibleDC(Some(screen));
        if mem.is_invalid() {
            bail!("CreateCompatibleDC failed");
        }
        let _mem = MemDc(mem);
        let bmp = CreateCompatibleBitmap(screen, rect.w, rect.h);
        if bmp.is_invalid() {
            bail!("CreateCompatibleBitmap failed");
        }
        let _bmp = BmpGuard(bmp);
        let old = SelectObject(mem, bmp.into());
        if old.is_invalid() {
            bail!("SelectObject failed");
        }
        let _sel = SelectGuard(mem, old);
        let ok = BitBlt(mem, 0, 0, rect.w, rect.h, Some(screen), rect.x, rect.y, SRCCOPY | CAPTUREBLT);
        if ok.is_err() {
            bail!("screen capture failed (secure desktop or display off?)");
        }
        let buf = read_dib(mem, bmp, rect)?;
        Ok(Frame { rect, rgba: buf })
    }
}

/// Capture a specific window even when occluded behind other windows using
/// `PrintWindow(PW_RENDERFULLCONTENT)`. Fails cleanly if the window refuses or
/// renders blank so the caller can fall back to monitor capture.
pub fn capture_window(hwnd: isize, rect: Rect) -> Result<Frame> {
    if hwnd == 0 || rect.is_empty() {
        bail!("invalid window capture target");
    }
    unsafe {
        let screen = GetDC(None);
        if screen.is_invalid() {
            bail!("GetDC failed");
        }
        let _screen = ScreenDc(screen);
        let mem = CreateCompatibleDC(Some(screen));
        if mem.is_invalid() {
            bail!("CreateCompatibleDC failed");
        }
        let _mem = MemDc(mem);
        let bmp = CreateCompatibleBitmap(screen, rect.w, rect.h);
        if bmp.is_invalid() {
            bail!("CreateCompatibleBitmap failed");
        }
        let _bmp = BmpGuard(bmp);
        let old = SelectObject(mem, bmp.into());
        if old.is_invalid() {
            bail!("SelectObject failed");
        }
        let _sel = SelectGuard(mem, old);
        let ok = PrintWindow(HWND(hwnd as *mut _), mem, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool();
        if !ok {
            bail!("PrintWindow declined");
        }
        let buf = read_dib(mem, bmp, rect)?;
        let f = Frame { rect, rgba: buf };
        if f.is_black() {
            bail!("PrintWindow produced a black frame");
        }
        Ok(f)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_ignores_tiny_change_but_sees_big_one() {
        let rect = Rect::new(0, 0, 320, 180);
        let mut a = Frame { rect, rgba: vec![200; 320 * 180 * 4] };
        let h0 = a.hash();
        a.rgba[4 * (10 * 320 + 10)] = 0; // one pixel
        assert_eq!(a.hash(), h0);
        for p in a.rgba[..320 * 90 * 4].iter_mut() {
            *p = 0;
        }
        assert_ne!(a.hash(), h0);
        assert!(!a.is_black());
        let b = Frame { rect, rgba: vec![0; 320 * 180 * 4] };
        assert!(b.is_black());
    }

    #[test]
    fn diff_grids_reports_pct_and_bbox() {
        let g1 = [100u8; GRID_LEN];
        let mut g2 = g1;
        let same = diff_grids(&g1, &g2, 1280, 720);
        assert_eq!(same.changed_cells, 0);
        assert!(same.bbox.is_none());
        g2[GRID_W + 2] = 105; // below noise threshold
        assert_eq!(diff_grids(&g1, &g2, 1280, 720).changed_cells, 0);
        g2[GRID_W + 2] = 200;
        let d = diff_grids(&g1, &g2, 1280, 720);
        assert_eq!(d.changed_cells, 1);
        assert!(d.changed_pct > 0.1 && d.changed_pct < 0.25);
        assert_eq!(d.bbox, Some(Rect::new(80, 40, 40, 40)));
        // ROI strictly inside cells (4..8, 4..8) ignores the change at (2, 1).
        let roi_same = diff_grids_roi(&g1, &g2, 1280, 720, Some((4, 4, 8, 8)));
        assert_eq!(roi_same.changed_cells, 0);
        let roi_hit = diff_grids_roi(&g1, &g2, 1280, 720, Some((2, 1, 4, 3)));
        assert_eq!(roi_hit.changed_cells, 1);
        assert!(roi_hit.changed_pct > 24.0 && roi_hit.changed_pct < 26.0);
    }

    #[test]
    fn real_capture_primary() {
        crate::dpi::make_dpi_aware();
        let m = monitors();
        assert!(!m.is_empty());
        if let Ok(f) = capture(Rect::new(m[0].rect.x, m[0].rect.y, 64, 64)) {
            assert_eq!(f.rgba.len(), 64 * 64 * 4);
        }
    }
}
