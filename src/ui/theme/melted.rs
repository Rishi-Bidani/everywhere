//! Everything is melting: butter, tangerine and raspberry run off the search bar, over chocolate in
//! the dark and cream in the light.

use super::{Color, Flavors, Palette, SEGOE, Shape, Theme};
use crate::ui::canvas::Canvas;
use crate::ui::format;
use crate::ui::goo::{Goo, jitter};
use crate::ui::layout::Rect;

/// What melts is the same in light and dark. Only what it melts over changes.
const BUTTER: Color = Color(0xffd23f);
const TANGERINE: Color = Color(0xff7a30);
const RASPBERRY: Color = Color(0xb8284f);
const MINT: Color = Color(0x8fe3b8);
const CREAM: Color = Color(0xfff1dc);
/// For anything written on the bright colors.
const INK: Color = Color(0x2b150e);

const FLAVORS: Flavors = Flavors {
    folders: BUTTER,
    documents: Color(0x86d8c3),
    images: Color(0xa6d65c),
    video: Color(0xf57396),
    audio: Color(0xbe94ea),
    code: Color(0x7dbdec),
    apps: TANGERINE,
    other: Color(0xd5b293),
};

const DARK: Palette = Palette {
    dark: true,
    background: Color(0x22120e),
    hover: Color(0x362019),
    text: CREAM,
    muted: Color(0xb89783),
    accent: Color(0xff9a4d),
    title: Color(0xff9a4d),
    caption: None,
    field: BUTTER,
    on_field: INK,
    clear_hover: RASPBERRY,
    selection: TANGERINE,
    on_selection: INK,
    on_selection_marked: CREAM,
    selected_tile: Some(BUTTER),
    on_flavor: INK,
    all: BUTTER,
    on_all: INK,
    scroll_hover: TANGERINE,
    // On the puddles, which are the same in both.
    footer_text: CREAM,
    busy: BUTTER,
    live: MINT,
    flavors: FLAVORS,
};

const LIGHT: Palette = Palette {
    dark: false,
    background: Color(0xfff2dc),
    hover: Color(0xf6dfbf),
    text: INK,
    muted: Color(0x7d5c48),
    accent: Color(0xa8350a),
    title: Color(0xa8350a),
    ..DARK
};

const SHAPE: Shape = Shape {
    search_height: 64.0,
    search_text: 21.0,
    search_bold: true,
    // Below the search bar's drips.
    chips_top: 116.0,
    header: 154.0,
    heading: 62.0,
    recent_title: "Still warm",
    empty_title: "Nothing but puddles",
    title_size: 32.0,
    drips: true,
    wobbles: true,
    rounding: 1.0,
    fonts: SEGOE,
};

pub struct Melted;

impl Theme for Melted {
    fn id(&self) -> &'static str {
        "melted"
    }

    fn name(&self) -> &'static str {
        "Melted"
    }

    fn palette(&self, dark: bool) -> &'static Palette {
        if dark { &DARK } else { &LIGHT }
    }

    fn shape(&self) -> &'static Shape {
        &SHAPE
    }

    /// Three flavors, each running out from under the one above.
    fn search_bar(&self, canvas: &mut Canvas, _: &Palette, field: Rect, chips_end: f32, wobble: f32) {
        let layers = [(RASPBERRY, 11.0, 19.0, 50.0), (TANGERINE, 5.5, 17.0, 42.0), (BUTTER, 0.0, 13.0, 31.0)];
        for (layer, (color, lower, short, long)) in layers.into_iter().enumerate() {
            let body = Rect::new(field.x, field.y + lower, field.w, field.h);
            let mut goo = Goo::new(body, 25.0, 10.0);
            let mut drop = None;
            let mut seed = layer as u32 * 1000;
            let mut x = body.x + 22.0 + 17.0 * jitter(seed);
            while x < body.x + body.w - 18.0 {
                seed += 1;
                let size = jitter(seed + 100);
                // Long ones only fall where there are no filters to cover.
                let falls = x > chips_end && jitter(seed + 200) < 0.5;
                let reach = if falls { long * (0.5 + 0.5 * size) } else { short * size * size };
                let swing = (wobble * 15.0 + seed as f32).sin() * wobble;
                let length = reach * (1.0 + 0.3 * swing) + 2.5 * wobble;
                let radius = 3.6 + 3.4 * jitter(seed + 300);
                goo.drip(x, length, radius);
                if falls && size > 0.65 && drop.is_none() && layer > 0 {
                    drop = Some((x, body.y + body.h + length + radius * 3.2, radius * 0.65));
                }
                x += 19.0 + 25.0 * jitter(seed + 400);
            }
            canvas.goo(&goo, color);
            if let Some((x, y, r)) = drop {
                canvas.fill(Rect::new(x - r, y - r * 1.3, r * 2.0, r * 2.6), r, color, 1.0);
            }
        }
        // Wet shine, clear of where the text goes.
        canvas.fill(Rect::new(field.x + 24.0, field.y + 7.0, 46.0, 5.0), 2.5, CREAM, 0.75);
        canvas.fill(Rect::new(field.x + 75.0, field.y + 7.0, 9.0, 5.0), 2.5, CREAM, 0.75);
    }

    fn chip(&self, canvas: &mut Canvas, _: &Palette, chip: Rect, color: Color) {
        let mut blob = Goo::new(Rect::new(chip.x, chip.y, chip.w, chip.h - 2.0), 13.0, 5.0);
        blob.drip(chip.x + chip.w * 0.27, 2.0, 3.0);
        blob.drip(chip.x + chip.w * 0.74, 6.0, 3.2);
        canvas.goo(&blob, color);
    }

    /// The fresher the change, the more it is still dripping.
    fn tile(&self, canvas: &mut Canvas, tile: Rect, color: Color, age: Option<u64>, seed: u32) {
        let mut blob = Goo::new(tile, 12.0, 6.0);
        let drips = match age {
            Some(age) if age < format::HOUR => 3,
            Some(age) if age < format::DAY => 2,
            Some(_) => 0,
            None => 1 + seed % 2,
        };
        for drip in 0..drips {
            let along = [0.72, 0.3, 0.52][drip as usize] + 0.08 * (jitter(seed.wrapping_add(drip)) - 0.5);
            let length = [7.0, 3.0, 5.0][drip as usize] * (0.6 + 0.4 * jitter(seed.wrapping_add(drip + 9)));
            blob.drip(tile.x + tile.w * along, length, 3.0);
        }
        canvas.goo(&blob, color);
    }

    fn selection(&self, canvas: &mut Canvas, palette: &Palette, row: Rect) {
        let mut puddle = Goo::new(Rect::new(row.x, row.y + 2.0, row.w, row.h - 9.0), 18.0, 8.0);
        let (mut x, mut seed) = (row.x + 22.0, 7000);
        while x < row.x + row.w - 20.0 {
            let size = jitter(seed);
            puddle.drip(x, 5.0 * size * size, 2.6 + 1.8 * size);
            x += 18.0 + 34.0 * jitter(seed + 100);
            seed += 1;
        }
        canvas.goo(&puddle, palette.selection);
    }

    fn thumb(&self, canvas: &mut Canvas, thumb: Rect, color: Color) {
        let mut drip = Goo::new(Rect::new(thumb.x + 0.5, thumb.y, 3.0, thumb.h - 9.0), 1.5, 5.0);
        drip.drip(thumb.x + 2.0, 4.5, 3.6);
        canvas.goo(&drip, color);
    }

    /// Two puddles the status sits in.
    fn footer(&self, canvas: &mut Canvas, _: &Palette, footer: Rect) {
        let (top, area) = (footer.y, Rect::new(footer.x, footer.y - 4.0, footer.w, footer.h + 4.0));
        canvas.pool(area, |x| top + 2.0 + 3.0 * (x / 41.0).sin() + 1.5 * (x / 17.0).sin(), TANGERINE);
        canvas.pool(area, |x| top + 8.0 + 2.5 * (x / 53.0 + 2.0).sin() + (x / 13.0).sin(), RASPBERRY);
    }
}
