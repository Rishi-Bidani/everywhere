//! Big words, which can drip from the bottoms of their letters.

use everywhere::scan::wide;
use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::*;
use windows::core::{PCWSTR, Result};

use super::goo::jitter;

/// Room under the letters for the drips, in DIPs.
const RUN: f32 = 15.0;

/// Coverage for one word, made once and drawn in any color.
pub struct Lettering {
    pub coverage: Vec<u8>,
    pub width: i32,
    pub height: i32,
    /// From the top to where the letters sit, in pixels.
    pub baseline: i32,
}

impl Lettering {
    pub fn new(text: &str, family: &str, weight: i32, size: f32, scale: f32, drips: bool) -> Result<Self> {
        let text: Vec<u16> = text.encode_utf16().collect();
        let family = wide(family);
        // SAFETY: everything selected or created here is released before returning.
        unsafe {
            let dc = CreateCompatibleDC(None);
            let font = CreateFontW(
                -(size * scale).round() as i32,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                ANTIALIASED_QUALITY,
                0,
                PCWSTR(family.as_ptr()),
            );
            let old_font = SelectObject(dc, font.into());
            let (mut extent, mut metrics) = (SIZE::default(), TEXTMETRICW::default());
            let _ = GetTextExtentPoint32W(dc, &text, &mut extent);
            let _ = GetTextMetricsW(dc, &mut metrics);
            let (width, source_height) = (extent.cx.max(1), extent.cy.max(1));
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    biHeight: -source_height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut pixels = std::ptr::null_mut();
            let made = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut pixels, None, 0).map(|bitmap| {
                let old_bitmap = SelectObject(dc, bitmap.into());
                SetBkMode(dc, TRANSPARENT);
                SetTextColor(dc, windows::Win32::Foundation::COLORREF(0x00ff_ffff));
                let _ = TextOutW(dc, 0, 0, &text);
                let _ = GdiFlush();
                // A new DIB is zeroed, so any channel is the coverage.
                let source = std::slice::from_raw_parts(pixels.cast::<u32>(), (width * source_height) as usize);
                let mut lettering = if drips {
                    melt(source, width, source_height, metrics.tmAscent as f32, scale)
                } else {
                    let coverage = source.iter().map(|&pixel| pixel as u8).collect();
                    Lettering { coverage, width, height: source_height, baseline: 0 }
                };
                lettering.baseline = metrics.tmAscent;
                SelectObject(dc, old_bitmap);
                let _ = DeleteObject(bitmap.into());
                lettering
            });
            SelectObject(dc, old_font);
            let _ = DeleteObject(font.into());
            let _ = DeleteDC(dc);
            made
        }
    }
}

/// Hangs a drip from most of the places where a letter rests on the baseline.
fn melt(source: &[u32], width: i32, source_height: i32, baseline: f32, scale: f32) -> Lettering {
    let height = source_height + (RUN * scale).ceil() as i32;
    let mut coverage = vec![0u8; (width * height) as usize];
    for (to, &from) in coverage.iter_mut().zip(source) {
        *to = from as u8;
    }
    // Just above the baseline, as round letters dip a little below it.
    let resting = ((baseline - 2.0 * scale) as i32).clamp(0, source_height - 1);
    let inked = |x: i32| x < width && source[(resting * width + x) as usize] & 0xff > 127;

    let (mut x, mut seed) = (0, 0);
    while x < width {
        let from = x;
        while inked(x) {
            x += 1;
        }
        let half = (x - from) as f32 / 2.0;
        x += 1;
        if half < 1.2 * scale {
            continue;
        }
        seed += 1;
        let size = jitter(seed);
        if size < 0.22 {
            continue;
        }
        let neck = (half * 0.6).min(2.3 * scale);
        let bead = neck * 1.45;
        let center = from as f32 + half;
        let top = resting as f32;
        let end = (baseline + (RUN * scale - bead - 1.0) * size * size).min(height as f32 - bead - 1.0);
        let spread = half.min(5.0 * scale).max(bead);
        let columns = ((center - spread - 1.0) as i32).max(0)..((center + spread + 2.0) as i32).min(width);
        for y in resting..height {
            let middle = y as f32 + 0.5;
            // Wide where it leaves the letter, narrowing into the neck.
            let wide = neck + (spread - neck) * (-(middle - top) / (2.6 * scale)).exp();
            for x in columns.clone() {
                let across = x as f32 + 0.5 - center;
                let stem = if middle <= end { across.abs() - wide } else { f32::MAX };
                let drop = (across * across + (middle - end) * (middle - end)).sqrt() - bead;
                let covered = ((0.5 - stem.min(drop)).clamp(0.0, 1.0) * 255.0) as u8;
                let pixel = &mut coverage[(y * width + x) as usize];
                *pixel = (*pixel).max(covered);
            }
        }
    }
    Lettering { coverage, width, height, baseline: 0 }
}
