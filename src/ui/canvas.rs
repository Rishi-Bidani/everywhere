//! A window painted one strip at a time through a single small bitmap.
//!
//! Text is GDI's and shapes are antialiased here. A Direct2D target brings in WARP and a few
//! window-sized surfaces, over 10 MB in all. This stays under 2 MB, even maximized at 4K.

use windows::Win32::Foundation::{RECT, SIZE};
use windows::Win32::Graphics::Gdi::*;
use windows::core::Result;

use super::goo::Goo;
use super::layout::Rect;
use super::lettering::Lettering;
use super::theme::Color;

const STRIP_HEIGHT: i32 = 96;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
    /// Left, shortened in the middle so the last folder stays readable.
    Path,
}

pub struct Canvas {
    dc: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    pixels: *mut u32,
    width: i32,
    scale: f32,
    /// The window row at the top of the strip being drawn.
    top: i32,
    /// The window rows that may be drawn to.
    rows: (i32, i32),
    strip: (i32, i32),
}

impl Canvas {
    pub fn new(width: i32, scale: f32) -> Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -STRIP_HEIGHT,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = std::ptr::null_mut();
        // SAFETY: `info` describes the bitmap; both objects are freed in Drop.
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bitmap = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut pixels, None, 0) {
                Ok(bitmap) => bitmap,
                Err(e) => {
                    let _ = DeleteDC(dc);
                    return Err(e);
                }
            };
            let previous = SelectObject(dc, bitmap.into());
            SetBkMode(dc, TRANSPARENT);
            let pixels = pixels.cast();
            Ok(Self { dc, bitmap, previous, pixels, width, scale, top: 0, rows: (0, 0), strip: (0, 0) })
        }
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn fits(&self, width: i32, scale: f32) -> bool {
        self.width == width && self.scale == scale
    }

    /// Calls `draw` for each strip covering `dirty`, copying every one to `window`.
    pub fn paint(&mut self, window: HDC, dirty: RECT, background: Color, mut draw: impl FnMut(&mut Canvas)) {
        let mut top = dirty.top;
        while top < dirty.bottom {
            let bottom = (top + STRIP_HEIGHT).min(dirty.bottom);
            self.top = top;
            self.rows = (top, bottom);
            self.strip = (top, bottom);
            self.pixels().fill(background.0);
            draw(self);
            // SAFETY: both contexts are valid for the duration of the paint.
            unsafe {
                let _ = GdiFlush();
                let _ = BitBlt(window, 0, top, self.width, bottom - top, Some(self.dc), 0, 0, SRCCOPY);
            }
            top = bottom;
        }
    }

    fn pixels(&mut self) -> &mut [u32] {
        // SAFETY: the bitmap is width * STRIP_HEIGHT pixels and lives as long as `self`.
        // GdiFlush finishes pending text before the memory is touched.
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts_mut(self.pixels, (self.width * STRIP_HEIGHT) as usize)
        }
    }

    /// Runs `draw` limited to the rows of `area`.
    pub fn clipped(&mut self, area: Rect, draw: impl FnOnce(&mut Canvas)) {
        let area = self.to_pixels(area);
        self.rows = (self.strip.0.max(area.top), self.strip.1.min(area.bottom));
        if self.rows.0 < self.rows.1 {
            draw(self);
        }
        self.rows = self.strip;
    }

    fn to_pixels(&self, r: Rect) -> RECT {
        let px = |v: f32| (v * self.scale).round() as i32;
        RECT { left: px(r.x), top: px(r.y), right: px(r.x + r.w), bottom: px(r.y + r.h) }
    }

    /// Whether any of `r` is in the strip being drawn.
    pub fn shows(&self, r: Rect) -> bool {
        let r = self.to_pixels(r);
        r.top < self.rows.1 && r.bottom > self.rows.0
    }

    pub fn fill(&mut self, r: Rect, radius: f32, color: Color, alpha: f32) {
        self.shape(r, radius, color, alpha);
    }

    fn shape(&mut self, r: Rect, radius: f32, color: Color, alpha: f32) {
        if !self.shows(r) {
            return;
        }
        let edge = self.to_pixels(r);
        let (half_w, half_h) = ((edge.right - edge.left) as f32 / 2.0, (edge.bottom - edge.top) as f32 / 2.0);
        let (center_x, center_y) = (edge.left as f32 + half_w, edge.top as f32 + half_h);
        let radius = (radius * self.scale).min(half_w).min(half_h);

        let (left, right) = (edge.left.max(0), edge.right.min(self.width));
        let (first, last) = (edge.top.max(self.rows.0), edge.bottom.min(self.rows.1));
        let (width, top) = (self.width, self.top);
        let pixels = self.pixels();
        for y in first..last {
            let from_center_y = (y as f32 + 0.5 - center_y).abs();
            let dy = from_center_y - (half_h - radius);
            let row = ((y - top) * width) as usize;
            for x in left..right {
                let from_center_x = (x as f32 + 0.5 - center_x).abs();
                let dx = from_center_x - (half_w - radius);
                // Signed distance to the edge of the rounded rectangle.
                let distance = if dx > 0.0 && dy > 0.0 { (dx * dx + dy * dy).sqrt() } else { dx.max(dy) } - radius;
                let coverage = (0.5 - distance).clamp(0.0, 1.0);
                if coverage > 0.0 {
                    let pixel = &mut pixels[row + x as usize];
                    *pixel = blend(*pixel, color.0, (coverage * alpha * 256.0) as u32);
                }
            }
        }
    }

    pub fn goo(&mut self, goo: &Goo, color: Color) {
        let bounds = goo.bounds();
        if !self.shows(bounds) {
            return;
        }
        let area = self.to_pixels(bounds);
        let (left, right) = (area.left.max(0), area.right.min(self.width));
        let (first, last) = (area.top.max(self.rows.0), area.bottom.min(self.rows.1));
        let (width, top, scale) = (self.width, self.top, self.scale);
        let pixels = self.pixels();
        let mut near = Vec::new();
        for x in left..right {
            let at_x = (x as f32 + 0.5) / scale;
            goo.near(at_x, &mut near);
            let (solid, reach) = goo.span(at_x, &near);
            for y in first..last {
                let at_y = (y as f32 + 0.5) / scale;
                if solid.contains(&at_y) {
                    pixels[((y - top) * width + x) as usize] = color.0;
                    continue;
                }
                if at_y > reach {
                    break;
                }
                let distance = goo.distance(at_x, at_y, &near) * scale;
                let coverage = (0.5 - distance).clamp(0.0, 1.0);
                if coverage > 0.0 {
                    let pixel = &mut pixels[((y - top) * width + x) as usize];
                    *pixel = blend(*pixel, color.0, (coverage * 256.0) as u32);
                }
            }
        }
    }

    /// Fills `area` from the wavy line `surface` down.
    pub fn pool(&mut self, area: Rect, surface: impl Fn(f32) -> f32, color: Color) {
        if !self.shows(area) {
            return;
        }
        let area = self.to_pixels(area);
        let (left, right) = (area.left.max(0), area.right.min(self.width));
        let (first, last) = (area.top.max(self.rows.0), area.bottom.min(self.rows.1));
        let (width, top, scale) = (self.width, self.top, self.scale);
        let pixels = self.pixels();
        for x in left..right {
            let level = surface((x as f32 + 0.5) / scale) * scale;
            for y in first..last {
                let coverage = (y as f32 + 1.0 - level).clamp(0.0, 1.0);
                if coverage > 0.0 {
                    let pixel = &mut pixels[((y - top) * width + x) as usize];
                    *pixel = blend(*pixel, color.0, (coverage * 256.0) as u32);
                }
            }
        }
    }

    pub fn lettering(&mut self, lettering: &Lettering, x: f32, y: f32, color: Color) {
        let (at_x, at_y) = ((x * self.scale).round() as i32, (y * self.scale).round() as i32);
        let (left, right) = (at_x.max(0), (at_x + lettering.width).min(self.width));
        let (first, last) = (at_y.max(self.rows.0), (at_y + lettering.height).min(self.rows.1));
        let (width, top) = (self.width, self.top);
        if first >= last {
            return;
        }
        let pixels = self.pixels();
        for y in first..last {
            for x in left..right {
                let covered = lettering.coverage[((y - at_y) * lettering.width + x - at_x) as usize] as u32;
                if covered > 0 {
                    let pixel = &mut pixels[((y - top) * width + x) as usize];
                    *pixel = blend(*pixel, color.0, covered * 256 / 255);
                }
            }
        }
    }

    pub fn text(&mut self, text: &[u16], font: HFONT, r: Rect, color: Color, align: Align) {
        if text.is_empty() || r.w <= 0.0 || !self.shows(r) {
            return;
        }
        let mut area = self.to_pixels(r);
        area.top -= self.top;
        area.bottom -= self.top;
        let format = DT_SINGLELINE
            | DT_VCENTER
            | DT_NOPREFIX
            | match align {
                Align::Left => DT_LEFT | DT_END_ELLIPSIS,
                Align::Center => DT_CENTER | DT_END_ELLIPSIS,
                Align::Right => DT_RIGHT | DT_END_ELLIPSIS,
                Align::Path => DT_LEFT | DT_PATH_ELLIPSIS | DT_END_ELLIPSIS,
            };
        // DrawText edits the buffer when it shortens paths.
        let mut text = text.to_vec();
        // SAFETY: plain drawing into our own context.
        unsafe {
            let saved = SaveDC(self.dc);
            IntersectClipRect(self.dc, 0, self.rows.0 - self.top, self.width, self.rows.1 - self.top);
            SelectObject(self.dc, font.into());
            SetTextColor(self.dc, color.gdi());
            DrawTextW(self.dc, &mut text, &mut area, format);
            let _ = RestoreDC(self.dc, saved);
        }
    }

    /// The width of `text` in DIPs.
    pub fn measure(&self, text: &[u16], font: HFONT) -> f32 {
        let mut size = SIZE::default();
        // SAFETY: plain measurement with a valid out-pointer.
        unsafe {
            let previous = SelectObject(self.dc, font.into());
            let _ = GetTextExtentPoint32W(self.dc, text, &mut size);
            SelectObject(self.dc, previous);
        }
        size.cx as f32 / self.scale
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        // SAFETY: created in `new` and owned exclusively.
        unsafe {
            SelectObject(self.dc, self.previous);
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// `weight` is out of 256.
fn blend(under: u32, over: u32, weight: u32) -> u32 {
    let mix = |mask: u32| (((under & mask) * (256 - weight) + (over & mask) * weight) >> 8) & mask;
    mix(0x00ff_00ff) | mix(0x0000_ff00)
}
