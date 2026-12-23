//! Mapping between screenshot pixels (what the model sees) and physical
//! virtual-desktop pixels (what Windows uses when the process is PMv2 aware).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    pub fn center(&self) -> (i32, i32) {
        (self.x + self.w / 2, self.y + self.h / 2)
    }
    pub fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && py >= self.y && px < self.right() && py < self.bottom()
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
    pub fn intersect(&self, o: &Rect) -> Rect {
        let x = self.x.max(o.x);
        let y = self.y.max(o.y);
        let r = self.right().min(o.right());
        let b = self.bottom().min(o.bottom());
        Rect::new(x, y, (r - x).max(0), (b - y).max(0))
    }
}

/// Screenshot ↔ screen mapping for one observation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Mapping {
    /// The physical region the screenshot shows (a monitor, or an inspect crop).
    pub source: Rect,
    /// Size of the image the model received.
    pub image_w: u32,
    pub image_h: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MapError {
    OutOfFrame { x: i32, y: i32, w: u32, h: u32 },
}

impl std::fmt::Display for MapError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MapError::OutOfFrame { x, y, w, h } => {
                write!(f, "out_of_frame: {x},{y} is outside the {w}x{h} screenshot")
            }
        }
    }
}

impl Mapping {
    /// Largest image that fits `max_long_edge` while keeping the aspect ratio.
    pub fn fit(source: Rect, max_long_edge: u32) -> Mapping {
        let long = source.w.max(source.h).max(1) as f64;
        let s = (max_long_edge as f64 / long).min(1.0);
        Mapping {
            source,
            image_w: ((source.w as f64 * s).round() as u32).max(1),
            image_h: ((source.h as f64 * s).round() as u32).max(1),
        }
    }

    pub fn scale_x(&self) -> f64 {
        self.source.w as f64 / self.image_w as f64
    }
    pub fn scale_y(&self) -> f64 {
        self.source.h as f64 / self.image_h as f64
    }

    /// Model pixel → physical pixel. Rejects points outside the image (with a
    /// 2 px tolerance for models that click the very edge).
    pub fn to_screen(&self, x: i32, y: i32) -> Result<(i32, i32), MapError> {
        let tol = 2;
        if x < -tol || y < -tol || x > self.image_w as i32 + tol || y > self.image_h as i32 + tol {
            return Err(MapError::OutOfFrame { x, y, w: self.image_w, h: self.image_h });
        }
        let x = x.clamp(0, self.image_w as i32 - 1);
        let y = y.clamp(0, self.image_h as i32 - 1);
        let px = self.source.x + ((x as f64 + 0.5) * self.scale_x()).floor() as i32;
        let py = self.source.y + ((y as f64 + 0.5) * self.scale_y()).floor() as i32;
        Ok((px.min(self.source.right() - 1), py.min(self.source.bottom() - 1)))
    }

    /// Physical rect → model rect (for listing elements in screenshot pixels).
    pub fn to_image_rect(&self, r: &Rect) -> Rect {
        let x = ((r.x - self.source.x) as f64 / self.scale_x()).round() as i32;
        let y = ((r.y - self.source.y) as f64 / self.scale_y()).round() as i32;
        let w = (r.w as f64 / self.scale_x()).round() as i32;
        let h = (r.h as f64 / self.scale_y()).round() as i32;
        Rect::new(x, y, w, h)
    }

    /// Model rect → physical rect (inspect crops).
    pub fn to_screen_rect(&self, r: &Rect) -> Rect {
        let x = self.source.x + (r.x as f64 * self.scale_x()).round() as i32;
        let y = self.source.y + (r.y as f64 * self.scale_y()).round() as i32;
        let w = (r.w as f64 * self.scale_x()).round() as i32;
        let h = (r.h as f64 * self.scale_y()).round() as i32;
        Rect::new(x, y, w, h).intersect(&self.source)
    }
}

/// Normalise a physical point into SendInput's 0..=65535 virtual-desk space.
pub fn normalize_virtual(x: i32, y: i32, virt: Rect) -> (i32, i32) {
    let dw = (virt.w.max(2) as i64) - 1;
    let dh = (virt.h.max(2) as i64) - 1;
    let dx = x as i64 - virt.x as i64;
    let dy = y as i64 - virt.y as i64;
    let nx = ((dx * 65535 + dw / 2) / dw) as i32;
    let ny = ((dy * 65535 + dh / 2) / dh) as i32;
    (nx.clamp(0, 65535), ny.clamp(0, 65535))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_and_map() {
        // A 4K monitor left of the primary (negative origin).
        let m = Mapping::fit(Rect::new(-3840, 0, 3840, 2160), 1280);
        assert_eq!((m.image_w, m.image_h), (1280, 720));
        assert_eq!(m.to_screen(0, 0).unwrap(), (-3839, 1));
        assert_eq!(m.to_screen(640, 360).unwrap(), (-1919, 1081));
        assert_eq!(m.to_screen(1279, 719).unwrap(), (-2, 2158));
        assert!(m.to_screen(1400, 10).is_err());
        assert!(m.to_screen(-10, 10).is_err());
    }

    #[test]
    fn no_upscale() {
        let m = Mapping::fit(Rect::new(0, 0, 1024, 768), 1280);
        assert_eq!((m.image_w, m.image_h), (1024, 768));
        assert_eq!(m.to_screen(100, 50).unwrap(), (100, 50));
    }

    #[test]
    fn rect_roundtrip() {
        let m = Mapping::fit(Rect::new(1920, 0, 2560, 1440), 1280);
        let r = m.to_image_rect(&Rect::new(1920 + 200, 100, 400, 60));
        assert_eq!(r, Rect::new(100, 50, 200, 30));
        assert_eq!(m.to_screen_rect(&r), Rect::new(2120, 100, 400, 60));
    }

    #[test]
    fn normalize() {
        let v = Rect::new(-1920, 0, 3840, 1080);
        assert_eq!(normalize_virtual(-1920, 0, v), (0, 0));
        assert_eq!(normalize_virtual(1919, 1079, v), (65535, 65535));
    }
}
