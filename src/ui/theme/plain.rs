//! Nothing melts: the same chunky search bar as a solid slab, on graphite in the dark and paper in the
//! light.

use super::{Color, Flavors, Palette, SEGOE, Shape, Theme};
use crate::ui::canvas::Canvas;
use crate::ui::layout::Rect;

const FLAVORS: Flavors = Flavors {
    folders: Color(0xf2c14e),
    documents: Color(0x7fc8b6),
    images: Color(0x9cc96b),
    video: Color(0xe9849d),
    audio: Color(0xb39ae0),
    code: Color(0x7fb2e5),
    apps: Color(0xf0975a),
    other: Color(0xc4b9aa),
};

const DARK: Palette = Palette {
    dark: true,
    background: Color(0x18191c),
    hover: Color(0x25272b),
    text: Color(0xeeeeec),
    muted: Color(0x8d9097),
    accent: Color(0xf2c14e),
    title: Color(0xf2c14e),
    caption: None,
    field: Color(0xeeeeec),
    on_field: Color(0x18191c),
    clear_hover: Color(0xd9534f),
    selection: Color(0xf2c14e),
    on_selection: Color(0x18191c),
    on_selection_marked: Color(0x18191c),
    selected_tile: Some(Color(0xfaf8f2)),
    on_flavor: Color(0x18191c),
    all: Color(0xeeeeec),
    on_all: Color(0x18191c),
    scroll_hover: Color(0xeeeeec),
    footer_text: Color(0x8d9097),
    busy: Color(0xf2c14e),
    live: Color(0x6cc28f),
    flavors: FLAVORS,
};

const LIGHT: Palette = Palette {
    dark: false,
    background: Color(0xf7f6f2),
    hover: Color(0xebe9e3),
    text: Color(0x1c1d20),
    muted: Color(0x6c6f76),
    accent: Color(0xa86b00),
    title: Color(0xa86b00),
    field: Color(0x1c1d20),
    on_field: Color(0xf7f6f2),
    all: Color(0x1c1d20),
    on_all: Color(0xf7f6f2),
    scroll_hover: Color(0x1c1d20),
    footer_text: Color(0x6c6f76),
    ..DARK
};

const SHAPE: Shape = Shape {
    search_height: 64.0,
    search_text: 21.0,
    search_bold: true,
    chips_top: 86.0,
    header: 124.0,
    heading: 50.0,
    recent_title: "Recent",
    empty_title: "No matches",
    title_size: 26.0,
    drips: false,
    wobbles: false,
    rounding: 1.0,
    fonts: SEGOE,
};

pub struct Plain;

impl Theme for Plain {
    fn id(&self) -> &'static str {
        "plain"
    }

    fn name(&self) -> &'static str {
        "Plain"
    }

    fn palette(&self, dark: bool) -> &'static Palette {
        if dark { &DARK } else { &LIGHT }
    }

    fn shape(&self) -> &'static Shape {
        &SHAPE
    }

    fn search_bar(&self, canvas: &mut Canvas, palette: &Palette, field: Rect, _: f32, _: f32) {
        canvas.fill(field, 18.0, palette.field, 1.0);
    }

    fn chip(&self, canvas: &mut Canvas, _: &Palette, chip: Rect, color: Color) {
        canvas.fill(chip, 14.0, color, 1.0);
    }

    fn tile(&self, canvas: &mut Canvas, tile: Rect, color: Color, _: Option<u64>, _: u32) {
        canvas.fill(tile, 9.0, color, 1.0);
    }

    fn selection(&self, canvas: &mut Canvas, palette: &Palette, row: Rect) {
        canvas.fill(Rect::new(row.x, row.y + 3.0, row.w, row.h - 6.0), 14.0, palette.selection, 1.0);
    }

    fn thumb(&self, canvas: &mut Canvas, thumb: Rect, color: Color) {
        canvas.fill(thumb, 2.0, color, 1.0);
    }

    fn footer(&self, canvas: &mut Canvas, palette: &Palette, footer: Rect) {
        canvas.fill(Rect::new(footer.x, footer.y, footer.w, 1.0), 0.0, palette.hover, 1.0);
    }
}
