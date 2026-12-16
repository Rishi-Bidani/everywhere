//! Like an old setup wizard: grey 3D buttons, a sunken white text box, navy selection with a dotted
//! focus rectangle, and Tahoma. Those wizards had no dark mode, and neither does this.

use super::{Color, Flavors, Palette, Shape, Theme, Typeface};
use crate::ui::canvas::Canvas;
use crate::ui::layout::Rect;

/// The classic button face and its edges.
const FACE: Color = Color(0xd4d0c8);
const HIGHLIGHT: Color = Color(0xffffff);
const SHADOW: Color = Color(0x808080);
const DARK_SHADOW: Color = Color(0x404040);
const NAVY: Color = Color(0x0a246a);
const BLACK: Color = Color(0x000000);

const PALETTE: Palette = Palette {
    dark: false,
    background: FACE,
    hover: Color(0xe2dfd8),
    text: BLACK,
    muted: Color(0x505050),
    accent: NAVY,
    title: NAVY,
    caption: Some((NAVY, HIGHLIGHT)),
    field: HIGHLIGHT,
    on_field: BLACK,
    clear_hover: NAVY,
    selection: NAVY,
    on_selection: HIGHLIGHT,
    on_selection_marked: HIGHLIGHT,
    selected_tile: None,
    on_flavor: BLACK,
    all: FACE,
    on_all: BLACK,
    scroll_hover: DARK_SHADOW,
    footer_text: BLACK,
    busy: Color(0x808000),
    live: Color(0x008000),
    flavors: Flavors {
        folders: Color(0xf5d66b),
        documents: HIGHLIGHT,
        images: Color(0x9ccf9c),
        video: Color(0xdca0a0),
        audio: Color(0xbcaee0),
        code: Color(0xa6c8e8),
        apps: FACE,
        other: FACE,
        pdf: Color(0xe08a8a),
    },
};

const SHAPE: Shape = Shape {
    search_height: 64.0,
    search_text: 21.0,
    search_bold: true,
    chips_top: 92.0,
    header: 130.0,
    heading: 48.0,
    empty_title: "No items match your search",
    title_size: 22.0,
    drips: false,
    wobbles: false,
    rounding: 0.0,
    fonts: Typeface { regular: "Tahoma", strong: "Tahoma", heavy: "Tahoma", heavy_weight: 900 },
};

/// Two one-pixel frames, each lit from the top left.
fn bevel(canvas: &mut Canvas, r: Rect, outer: (Color, Color), inner: (Color, Color)) {
    for (inset, (lit, shaded)) in [(0.0, outer), (1.0, inner)] {
        let (x, y, w, h) = (r.x + inset, r.y + inset, r.w - 2.0 * inset, r.h - 2.0 * inset);
        canvas.fill(Rect::new(x, y + h - 1.0, w, 1.0), 0.0, shaded, 1.0);
        canvas.fill(Rect::new(x + w - 1.0, y, 1.0, h), 0.0, shaded, 1.0);
        canvas.fill(Rect::new(x, y, w - 1.0, 1.0), 0.0, lit, 1.0);
        canvas.fill(Rect::new(x, y, 1.0, h - 1.0), 0.0, lit, 1.0);
    }
}

fn raised(canvas: &mut Canvas, r: Rect, face: Color) {
    canvas.fill(r, 0.0, face, 1.0);
    bevel(canvas, r, (HIGHLIGHT, DARK_SHADOW), (face, SHADOW));
}

/// The dotted rectangle around whatever has the keyboard.
fn focus(canvas: &mut Canvas, r: Rect, color: Color) {
    let mut x = r.x;
    while x < r.x + r.w {
        canvas.fill(Rect::new(x, r.y, 1.0, 1.0), 0.0, color, 1.0);
        canvas.fill(Rect::new(x, r.y + r.h - 1.0, 1.0, 1.0), 0.0, color, 1.0);
        x += 2.0;
    }
    let mut y = r.y + 2.0;
    while y < r.y + r.h - 1.0 {
        canvas.fill(Rect::new(r.x, y, 1.0, 1.0), 0.0, color, 1.0);
        canvas.fill(Rect::new(r.x + r.w - 1.0, y, 1.0, 1.0), 0.0, color, 1.0);
        y += 2.0;
    }
}

/// A groove: a shadow line with a highlight under it.
fn etched(canvas: &mut Canvas, x: f32, y: f32, w: f32) {
    canvas.fill(Rect::new(x, y, w, 1.0), 0.0, SHADOW, 1.0);
    canvas.fill(Rect::new(x, y + 1.0, w, 1.0), 0.0, HIGHLIGHT, 1.0);
}

pub struct Wizard;

impl Theme for Wizard {
    fn id(&self) -> &'static str {
        "wizard"
    }

    fn name(&self) -> &'static str {
        "Wizard"
    }

    fn palette(&self, _: bool) -> &'static Palette {
        &PALETTE
    }

    fn shape(&self) -> &'static Shape {
        &SHAPE
    }

    /// The white page header, set off by a groove.
    fn backdrop(&self, canvas: &mut Canvas, _: &Palette, window: Rect, field: Rect, _: f32) {
        let bottom = field.y + field.h + 8.0;
        canvas.fill(Rect::new(window.x, window.y, window.w, bottom - window.y), 0.0, HIGHLIGHT, 1.0);
        etched(canvas, window.x, bottom, window.w);
    }

    fn search_bar(&self, canvas: &mut Canvas, palette: &Palette, field: Rect, _: f32, _: f32) {
        canvas.fill(field, 0.0, palette.field, 1.0);
        bevel(canvas, field, (SHADOW, HIGHLIGHT), (DARK_SHADOW, FACE));
    }

    /// A raised button with focus.
    fn chip(&self, canvas: &mut Canvas, _: &Palette, chip: Rect, _: Color) {
        raised(canvas, chip, FACE);
        focus(canvas, Rect::new(chip.x + 4.0, chip.y + 4.0, chip.w - 8.0, chip.h - 8.0), BLACK);
    }

    fn tile(&self, canvas: &mut Canvas, tile: Rect, color: Color, _: Option<u64>, _: u32) {
        raised(canvas, tile, color);
    }

    fn selection(&self, canvas: &mut Canvas, palette: &Palette, row: Rect) {
        let r = Rect::new(row.x, row.y + 3.0, row.w, row.h - 6.0);
        canvas.fill(r, 0.0, palette.selection, 1.0);
        focus(canvas, r, Color(0xffe680));
    }

    /// Wider than the others, like the old scroll boxes.
    fn thumb(&self, canvas: &mut Canvas, thumb: Rect, color: Color) {
        let face = if color == PALETTE.scroll_hover { HIGHLIGHT } else { FACE };
        raised(canvas, Rect::new(thumb.x - 4.0, thumb.y, 12.0, thumb.h), face);
    }

    fn footer(&self, canvas: &mut Canvas, _: &Palette, footer: Rect) {
        etched(canvas, footer.x, footer.y, footer.w);
    }
}
