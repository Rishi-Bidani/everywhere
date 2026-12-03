//! Geometry in DIPs, shared by painting and hit testing.

use everywhere::query::Category;

use super::theme::Shape;

pub const MARGIN: f32 = 16.0;
pub const ROW: f32 = 54.0;
pub const FOOTER: f32 = 42.0;
/// A theme's preview on the settings page.
const CARD_W: f32 = 220.0;
const CARD_H: f32 = 150.0;
/// Room under a card for its name.
const CARD_GAP: f32 = 48.0;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    None,
    Chip(Category),
    Row(usize),
    Noise,
    Clear,
    /// Opens and closes the settings.
    Gear,
    /// A theme on the settings page.
    Theme(usize),
    Scrollbar,
}

#[derive(Debug, Clone, Copy)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    /// Showing recent changes, under their heading.
    pub recent: bool,
    /// Showing the settings instead of a list.
    pub settings: bool,
    /// The theme's sizes.
    pub shape: &'static Shape,
}

impl Layout {
    /// Where the list starts, under the search bar and filters.
    pub fn header(&self) -> f32 {
        self.shape.header
    }

    pub fn search(&self) -> Rect {
        Rect::new(MARGIN, 8.0, self.width - 2.0 * MARGIN, self.shape.search_height)
    }

    /// Where the native edit control sits inside the search field, after the magnifier.
    pub fn edit(&self) -> Rect {
        let (field, clear) = (self.search(), self.clear());
        let h = (self.shape.search_text * 1.5).round();
        let x = field.x + field.h - 8.0;
        Rect::new(x, field.y + (field.h - h) / 2.0, clear.x - 6.0 - x, h)
    }

    pub fn clear(&self) -> Rect {
        let field = self.search();
        let size = (field.h - 12.0).min(32.0);
        let gap = (field.h - size) / 2.0 - 2.0;
        Rect::new(field.x + field.w - size - gap, field.y + (field.h - size) / 2.0, size, size)
    }

    pub fn chips(&self) -> impl Iterator<Item = (Category, Rect)> {
        let mut x = MARGIN;
        let top = self.shape.chips_top;
        Category::ALL.into_iter().map(move |category| {
            let w = category.label().len() as f32 * 7.0 + 24.0;
            let rect = Rect::new(x, top, w, 28.0);
            x += w + 4.0;
            (category, rect)
        })
    }

    pub fn gear(&self) -> Rect {
        Rect::new(self.width - MARGIN - 36.0, self.shape.chips_top, 36.0, 28.0)
    }

    /// The previews of `count` themes, in rows that fit the window.
    pub fn theme_cards(&self, count: usize) -> impl Iterator<Item = (usize, Rect)> {
        let across = (((self.width - 2.0 * MARGIN + 20.0) / (CARD_W + 20.0)) as usize).max(1);
        let top = self.header() + self.shape.heading + 8.0;
        (0..count).map(move |at| {
            let (column, row) = ((at % across) as f32, (at / across) as f32);
            (at, Rect::new(MARGIN + 4.0 + column * (CARD_W + 20.0), top + row * (CARD_H + CARD_GAP), CARD_W, CARD_H))
        })
    }

    pub fn list(&self) -> Rect {
        let top = self.header() + if self.recent { self.shape.heading } else { 0.0 };
        Rect::new(8.0, top, self.width - 16.0, (self.height - top - FOOTER).max(0.0))
    }

    pub fn noise(&self) -> Rect {
        Rect::new(self.width - MARGIN - 136.0, self.header() + self.shape.heading / 2.0 - 17.0, 136.0, 28.0)
    }

    pub fn max_scroll(&self, rows: usize) -> f32 {
        (rows as f32 * ROW - self.list().h).max(0.0)
    }

    pub fn row(&self, index: usize, scroll: f32) -> Rect {
        let list = self.list();
        Rect::new(list.x, list.y + index as f32 * ROW - scroll, list.w - 8.0, ROW)
    }

    pub fn visible(&self, rows: usize, scroll: f32) -> std::ops::Range<usize> {
        let first = ((scroll / ROW) as usize).min(rows);
        let last = (((scroll + self.list().h) / ROW).ceil() as usize).min(rows);
        first..last.max(first)
    }

    pub fn thumb(&self, rows: usize, scroll: f32) -> Option<Rect> {
        let max = self.max_scroll(rows);
        if max <= 0.0 {
            return None;
        }
        let list = self.list();
        let h = (list.h * list.h / (rows as f32 * ROW)).max(28.0);
        Some(Rect::new(self.width - 9.0, list.y + (list.h - h) * (scroll / max), 4.0, h))
    }

    /// `themes` is how many there are, for the settings page.
    pub fn hit(&self, x: f32, y: f32, rows: usize, scroll: f32, clear: bool, themes: usize) -> Target {
        if clear && self.clear().contains(x, y) {
            return Target::Clear;
        }
        if let Some((category, _)) = self.chips().find(|(_, r)| r.contains(x, y)) {
            return Target::Chip(category);
        }
        if self.gear().contains(x, y) {
            return Target::Gear;
        }
        if self.settings {
            let card = self.theme_cards(themes).find(|(_, card)| card.contains(x, y));
            return card.map_or(Target::None, |(at, _)| Target::Theme(at));
        }
        if self.recent && self.noise().contains(x, y) {
            return Target::Noise;
        }
        let list = self.list();
        if !list.contains(x, y) {
            return Target::None;
        }
        if x >= self.width - 14.0 && self.max_scroll(rows) > 0.0 {
            return Target::Scrollbar;
        }
        let row = ((y - list.y + scroll) / ROW) as usize;
        if row < rows { Target::Row(row) } else { Target::None }
    }
}
