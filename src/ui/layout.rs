//! Geometry in DIPs, shared by painting and hit testing.

use everywhere::query::Category;

pub const MARGIN: f32 = 16.0;
pub const ROW: f32 = 56.0;
pub const FOOTER: f32 = 34.0;
pub const LIST_TOP: f32 = 116.0;

pub const EXAMPLES: [(&str, &str); 4] = [
    ("*.pdf", "Match with wildcards"),
    ("ext:png,jpg", "Filter by extension"),
    ("folder:projects", "Only folders"),
    ("windows\\fonts", "Match part of a path"),
];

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
    Example(usize),
    Clear,
    Scrollbar,
}

#[derive(Debug, Clone, Copy)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
}

impl Layout {
    pub fn search(&self) -> Rect {
        Rect::new(MARGIN, 8.0, self.width - 2.0 * MARGIN, 52.0)
    }

    /// Where the native edit control sits inside the search field.
    pub fn edit(&self) -> Rect {
        let field = self.search();
        Rect::new(field.x + 48.0, field.y + 13.0, field.w - 92.0, 27.0)
    }

    pub fn clear(&self) -> Rect {
        let field = self.search();
        Rect::new(field.x + field.w - 40.0, field.y + 10.0, 32.0, 32.0)
    }

    pub fn chips(&self) -> impl Iterator<Item = (Category, Rect)> {
        let mut x = MARGIN;
        Category::ALL.into_iter().map(move |category| {
            let w = category.label().len() as f32 * 7.0 + 26.0;
            let rect = Rect::new(x, 72.0, w, 30.0);
            x += w + 6.0;
            (category, rect)
        })
    }

    pub fn list(&self) -> Rect {
        Rect::new(8.0, LIST_TOP, self.width - 16.0, (self.height - LIST_TOP - FOOTER).max(0.0))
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

    pub fn examples(&self) -> impl Iterator<Item = (usize, Rect)> {
        let w = 264.0f32.min((self.width - 3.0 * MARGIN) / 2.0);
        let left = (self.width - 2.0 * w - 12.0) / 2.0;
        let list = self.list();
        let top = (list.y + list.h / 2.0 + 18.0).max(list.y + 150.0);
        (0..EXAMPLES.len()).map(move |i| {
            let (column, row) = ((i % 2) as f32, (i / 2) as f32);
            (i, Rect::new(left + column * (w + 12.0), top + row * 62.0, w, 52.0))
        })
    }

    pub fn hit(&self, x: f32, y: f32, rows: usize, scroll: f32, show: Show) -> Target {
        if show.clear && self.clear().contains(x, y) {
            return Target::Clear;
        }
        if let Some((category, _)) = self.chips().find(|(_, r)| r.contains(x, y)) {
            return Target::Chip(category);
        }
        let list = self.list();
        if !list.contains(x, y) {
            return Target::None;
        }
        if show.welcome {
            return self.examples().find(|(_, r)| r.contains(x, y)).map_or(Target::None, |(i, _)| Target::Example(i));
        }
        if x >= self.width - 14.0 && self.max_scroll(rows) > 0.0 {
            return Target::Scrollbar;
        }
        let row = ((y - list.y + scroll) / ROW) as usize;
        if row < rows { Target::Row(row) } else { Target::None }
    }
}

/// The optional parts of the window.
#[derive(Debug, Clone, Copy)]
pub struct Show {
    pub clear: bool,
    pub welcome: bool,
}
