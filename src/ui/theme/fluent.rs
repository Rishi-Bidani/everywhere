//! Like Windows 11's own apps and the new File Explorer: Segoe UI Variable, a Mica-grey header over a
//! plain content area, a search pill like Start's, small rounded corners, subtle grey highlights
//! marked with a pill in the accent color Windows is set to, and colored icons without tiles.

use std::sync::OnceLock;

use everywhere::query::Category;
use windows::Win32::System::Registry::*;
use windows::core::w;

use super::{Color, Flavors, Palette, Shape, Theme, Typeface, glyph};
use crate::ui::canvas::Canvas;
use crate::ui::layout::Rect;

/// Windows' default blue, for when the accent can't be read.
const BLUE: (Color, Color) = (Color(0x005fb8), Color(0x60cdff));

/// The header the search bar and filters sit on, and the line under it.
const MICA: (Color, Color) = (Color(0xf3f3f3), Color(0x202020));
const STROKE: (Color, Color) = (Color(0xe0e0e0), Color(0x2e2e2e));
/// Around the search pill.
const OUTLINE: (Color, Color) = (Color(0xdcdcdc), Color(0x3a3a3a));
const RADIUS: f32 = 4.0;

const DARK: Palette = Palette {
    dark: true,
    background: Color(0x1c1c1c),
    hover: Color(0x2b2b2b),
    text: Color(0xffffff),
    muted: Color(0xb8b8b8),
    accent: BLUE.1,
    title: Color(0xffffff),
    caption: Some((MICA.1, Color(0xffffff))),
    field: Color(0x2b2b2b),
    on_field: Color(0xffffff),
    clear_hover: Color(0x3d3d3d),
    selection: Color(0x333333),
    on_selection: Color(0xffffff),
    on_selection_marked: BLUE.1,
    selected_tile: None,
    on_flavor: Color(0xffffff),
    all: Color(0x333333),
    on_all: Color(0xffffff),
    scroll_hover: Color(0xc5c5c5),
    footer_text: Color(0xb8b8b8),
    busy: Color(0xfce100),
    live: Color(0x6ccb5f),
    flavors: Flavors {
        folders: Color(0xf6bd3b),
        documents: Color(0x6aa9f0),
        images: Color(0x3fc1b0),
        video: Color(0xc28cf0),
        audio: Color(0xf07fa8),
        code: Color(0xa3adb8),
        apps: Color(0x8ca2ff),
        other: Color(0xa0a0a0),
    },
};

const LIGHT: Palette = Palette {
    dark: false,
    background: Color(0xffffff),
    hover: Color(0xededed),
    text: Color(0x1a1a1a),
    muted: Color(0x5f5f5f),
    accent: BLUE.0,
    title: Color(0x1a1a1a),
    caption: Some((MICA.0, Color(0x1a1a1a))),
    field: Color(0xffffff),
    on_field: Color(0x1a1a1a),
    clear_hover: Color(0xededed),
    selection: Color(0xe6e6e6),
    on_selection: Color(0x1a1a1a),
    on_selection_marked: BLUE.0,
    on_flavor: Color(0x1a1a1a),
    all: Color(0xe6e6e6),
    on_all: Color(0x1a1a1a),
    scroll_hover: Color(0x3d3d3d),
    footer_text: Color(0x5f5f5f),
    busy: Color(0x9d5d00),
    live: Color(0x0f7b0f),
    flavors: Flavors {
        folders: Color(0xf6bd3b),
        documents: Color(0x2b7cd3),
        images: Color(0x138a7e),
        video: Color(0x9a3fc1),
        audio: Color(0xc2306a),
        code: Color(0x5c6670),
        apps: Color(0x3b5bdb),
        other: Color(0x6b6b6b),
    },
    ..DARK
};

const SHAPE: Shape = Shape {
    search_height: 48.0,
    search_text: 16.0,
    search_bold: false,
    chips_top: 66.0,
    header: 108.0,
    heading: 44.0,
    recent_title: "Recent",
    empty_title: "No results",
    title_size: 20.0,
    drips: false,
    wobbles: false,
    // Corners of 16 elsewhere come out at 4, as on Windows' controls.
    rounding: 0.25,
    fonts: Typeface {
        regular: "Segoe UI Variable Text",
        strong: "Segoe UI Variable Text Semibold",
        heavy: "Segoe UI Variable Display Semibold",
        heavy_weight: 600,
    },
};

/// The palettes in Windows' accent color, read once.
fn palettes() -> &'static [Palette; 2] {
    static PALETTES: OnceLock<[Palette; 2]> = OnceLock::new();
    PALETTES.get_or_init(|| {
        let (light, dark) = accent().unwrap_or(BLUE);
        [
            Palette { accent: light, on_selection_marked: light, ..LIGHT },
            Palette { accent: dark, on_selection_marked: dark, ..DARK },
        ]
    })
}

/// The shades of the accent color Windows' own apps use on light and on dark.
fn accent() -> Option<(Color, Color)> {
    // Eight colors as RGBA, from lightest to darkest around the accent itself at 3.
    let mut shades = [0u8; 32];
    let mut size = shades.len() as u32;
    // SAFETY: `size` is the size of `shades`.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\Accent"),
            w!("AccentPalette"),
            RRF_RT_REG_BINARY,
            None,
            Some(shades.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status.is_err() || size != 32 {
        return None;
    }
    let shade = |at: usize| Color(u32::from_be_bytes([0, shades[at * 4], shades[at * 4 + 1], shades[at * 4 + 2]]));
    // Dark 1 on light, Light 2 on dark.
    Some((shade(4), shade(1)))
}

pub struct Fluent;

impl Theme for Fluent {
    fn id(&self) -> &'static str {
        "fluent"
    }

    fn name(&self) -> &'static str {
        "Windows 11"
    }

    fn palette(&self, dark: bool) -> &'static Palette {
        &palettes()[dark as usize]
    }

    fn shape(&self) -> &'static Shape {
        &SHAPE
    }

    /// The header in Mica grey, with the filters on it, like Explorer's command bar.
    fn backdrop(&self, canvas: &mut Canvas, palette: &Palette, window: Rect, field: Rect) {
        let bottom = field.y + field.h + 44.0;
        let (mica, stroke) = if palette.dark { (MICA.1, STROKE.1) } else { (MICA.0, STROKE.0) };
        canvas.fill(Rect::new(window.x, window.y, window.w, bottom - window.y), 0.0, mica, 1.0);
        canvas.fill(Rect::new(window.x, bottom, window.w, 1.0), 0.0, stroke, 1.0);
    }

    /// A pill with a thin outline, like the search box in Start.
    fn search_bar(&self, canvas: &mut Canvas, palette: &Palette, field: Rect, _: f32, _: f32) {
        let outline = if palette.dark { OUTLINE.1 } else { OUTLINE.0 };
        canvas.fill(field, field.h / 2.0, outline, 1.0);
        let inside = Rect::new(field.x + 1.0, field.y + 1.0, field.w - 2.0, field.h - 2.0);
        canvas.fill(inside, inside.h / 2.0, palette.field, 1.0);
    }

    /// A grey highlight with an accent pill under the label, like a selector bar.
    fn chip(&self, canvas: &mut Canvas, palette: &Palette, chip: Rect, _: Color) {
        canvas.fill(chip, RADIUS, palette.selection, 1.0);
        let pill = Rect::new(chip.x + chip.w / 2.0 - 8.0, chip.y + chip.h - 3.0, 16.0, 3.0);
        canvas.fill(pill, 1.5, palette.accent, 1.0);
    }

    fn clear_button(&self, canvas: &mut Canvas, palette: &Palette, button: Rect, hover: bool) -> Color {
        if hover {
            canvas.fill(button, button.h / 2.0, palette.clear_hover, 1.0);
            palette.text
        } else {
            palette.muted
        }
    }

    /// No tile: the icon itself is colored, as in Explorer.
    fn tile(&self, _: &mut Canvas, _: Rect, _: Color, _: Option<u64>, _: u32) {}

    fn icon(&self, _: &Palette, category: Category, tile: Color) -> (&'static str, Color) {
        // Folders filled in, as Explorer's are.
        let glyph = if category == Category::Folders { "\u{e8d5}" } else { glyph(category) };
        (glyph, tile)
    }

    /// Grey, with an accent pill at the start, like a list in Windows' own apps.
    fn selection(&self, canvas: &mut Canvas, palette: &Palette, row: Rect) {
        let r = Rect::new(row.x, row.y + 5.0, row.w, row.h - 8.0);
        canvas.fill(r, RADIUS, palette.selection, 1.0);
        canvas.fill(Rect::new(r.x, r.y + r.h / 2.0 - 8.0, 3.0, 16.0), 1.5, palette.accent, 1.0);
    }

    /// A hairline that widens when pointed at.
    fn thumb(&self, canvas: &mut Canvas, thumb: Rect, color: Color) {
        let hover = color == DARK.scroll_hover || color == LIGHT.scroll_hover;
        let w = if hover { 6.0 } else { 2.0 };
        canvas.fill(Rect::new(thumb.x + thumb.w - w, thumb.y, w, thumb.h), w / 2.0, color, 1.0);
    }

    /// Nothing: the status sits on the content, as in Explorer.
    fn footer(&self, _: &mut Canvas, _: &Palette, _: Rect) {}
}
