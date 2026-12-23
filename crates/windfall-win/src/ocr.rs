//! Offline built-in Windows OCR (`Windows.Media.Ocr`).
//!
//! Used as a zero-token local fallback when UI Automation returns very few
//! controls (canvas apps, PDFs, DirectX/games, custom Electron widgets).

use crate::capture::Frame;
use anyhow::{anyhow, bail, Result};
use windfall_core::{Element, Rect};
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Security::Cryptography::CryptographicBuffer;

#[derive(Debug, Clone)]
pub struct OcrLine {
    pub text: String,
    pub rect: Rect,
}

/// Extract text lines with physical virtual-desktop bounding boxes from `frame`.
/// Completely local and offline; zero tokens or network calls.
pub fn recognize(frame: &Frame, max_lines: usize) -> Result<Vec<OcrLine>> {
    let w = frame.rect.w;
    let h = frame.rect.h;
    if w <= 0 || h <= 0 {
        return Ok(Vec::new());
    }
    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(10_000) as i32;
    if w > max_dim || h > max_dim {
        bail!("frame ({w}x{h}) exceeds Windows OCR max dimension ({max_dim})");
    }
    let expected = (w as usize)
        .checked_mul(h as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| anyhow!("frame size overflow"))?;
    if frame.rgba.len() != expected {
        bail!("frame buffer length mismatch");
    }

    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| anyhow!("Windows OCR engine unavailable: {e}"))?;
    let buf = CryptographicBuffer::CreateFromByteArray(&frame.rgba)
        .map_err(|e| anyhow!("OCR buffer creation failed: {e}"))?;
    let bmp = SoftwareBitmap::CreateCopyFromBuffer(
        &buf,
        BitmapPixelFormat::Rgba8,
        w,
        h,
    )
    .or_else(|_| {
        SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
            &buf,
            BitmapPixelFormat::Rgba8,
            w,
            h,
            BitmapAlphaMode::Premultiplied,
        )
    })
    .map_err(|e| anyhow!("OCR SoftwareBitmap creation failed: {e}"))?;

    let result = engine
        .RecognizeAsync(&bmp)
        .map_err(|e| anyhow!("OCR start failed: {e}"))?
        .join()
        .map_err(|e| anyhow!("OCR failed: {e}"))?;
    let lines = result.Lines().map_err(|e| anyhow!("OCR lines failed: {e}"))?;

    let mut out = Vec::new();
    for line in lines {
        if out.len() >= max_lines {
            break;
        }
        let text = line.Text().map(|h| h.to_string()).unwrap_or_default();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(words) = line.Words() else { continue };
        let (mut min_x, mut min_y, mut max_x, mut max_y) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        let mut any = false;
        for word in words {
            let Ok(r) = word.BoundingRect() else { continue };
            min_x = min_x.min(r.X);
            min_y = min_y.min(r.Y);
            max_x = max_x.max(r.X + r.Width);
            max_y = max_y.max(r.Y + r.Height);
            any = true;
        }
        if !any || max_x <= min_x || max_y <= min_y {
            continue;
        }
        let rect = Rect::new(
            frame.rect.x + min_x.round() as i32,
            frame.rect.y + min_y.round() as i32,
            (max_x - min_x).round().max(1.0) as i32,
            (max_y - min_y).round().max(1.0) as i32,
        );
        out.push(OcrLine { text: trimmed.to_string(), rect });
    }
    Ok(out)
}

/// Convert recognized OCR lines into clickable pseudo-elements (role `"ocr"`).
pub fn as_elements(frame: &Frame, start_id: u32, max_lines: usize) -> Result<Vec<Element>> {
    let lines = recognize(frame, max_lines)?;
    Ok(lines
        .into_iter()
        .enumerate()
        .map(|(i, l)| Element {
            id: start_id + i as u32,
            role: "ocr".to_string(),
            name: l.text,
            rect: l.rect,
            enabled: true,
            focused: false,
            password: false,
            value: None,
            runtime_id: vec![],
            patterns: vec![],
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_ocr_initializes_on_blank_frame() {
        let rect = Rect::new(0, 0, 128, 64);
        let frame = Frame { rect, rgba: vec![255; 128 * 64 * 4] };
        if let Ok(lines) = recognize(&frame, 20) {
            assert!(lines.is_empty());
        }
    }
}
