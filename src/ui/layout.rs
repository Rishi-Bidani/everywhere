//! Geometry in DIPs, shared by painting and hit testing.

use everywhere::query::Category;
use everywhere::sort::Order;

use super::theme::Shape;

pub const MARGIN: f32 = 16.0;
pub const ROW: f32 = 54.0;
/// A row in a folder, which needs no second line for where it is.
pub const LIST_ROW: f32 = 36.0;
/// The back, forward and up buttons and the breadcrumbs.
pub const NAV: f32 = 40.0;
const NAV_BUTTON: f32 = 34.0;
/// The places down the left, as in Explorer, and the narrowest window that has room for them.
pub const SIDEBAR: f32 = 212.0;
const SIDEBAR_FROM: f32 = 860.0;
const SIDE_ROW: f32 = 32.0;
/// Between groups of places.
const SIDE_GAP: f32 = 14.0;
pub const FOOTER: f32 = 42.0;
/// The column headings over matches.
pub const COLUMNS: f32 = 30.0;
/// Where a row's name starts, and how wide its size and date are.
const NAME_X: f32 = 62.0;
const SIZE_W: f32 = 80.0;
const DATE_W: f32 = 104.0;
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
    /// A column heading, which sorts by it.
    Sort(Order),
    Scrollbar,
    Back,
    Forward,
    Up,
    /// A breadcrumb, counted from the first.
    Crumb(usize),
    /// A place in the sidebar.
    Side(usize),
    /// The chosen filter, shown while the filters are hidden. Clicking it clears it.
    Filter,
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
    /// Showing a folder, in short rows.
    pub compact: bool,
    /// How far the filters are shown, from 0 while nothing is typed to 1.
    pub chips: f32,
    /// The filter to show by the gear while the filters are hidden, if it isn't All.
    pub filter: Option<Category>,
}

impl Layout {
    /// Under the search bar, and the filters as far as they're showing.
    pub fn header(&self) -> f32 {
        let top = self.shape.chips_top;
        top + (self.shape.header - top) * self.chips
    }

    /// Under the navigation row.
    pub fn top(&self) -> f32 {
        self.header() + NAV
    }

    pub fn has_sidebar(&self) -> bool {
        !self.settings && self.width >= SIDEBAR_FROM
    }

    /// Where the list and what's over it start.
    pub fn left(&self) -> f32 {
        if self.has_sidebar() { SIDEBAR } else { 8.0 }
    }

    /// Each place in the sidebar. `groups` says which ones start a new group.
    pub fn sides(&self, groups: &[bool]) -> Vec<Rect> {
        let mut y = self.top() + 4.0;
        groups
            .iter()
            .enumerate()
            .map(|(at, &group)| {
                if group && at > 0 {
                    y += SIDE_GAP;
                }
                let r = Rect::new(8.0, y, SIDEBAR - 20.0, SIDE_ROW);
                y += SIDE_ROW;
                r
            })
            .collect()
    }

    /// The chosen filter, by the gear, while the filters are hidden.
    pub fn filter_pill(&self) -> Option<Rect> {
        let filter = self.filter.filter(|_| self.chips < 1.0)?;
        let w = filter.label().len() as f32 * 7.0 + 44.0;
        let gear = self.gear();
        Some(Rect::new(gear.x - 8.0 - w, gear.y + 2.0, w, gear.h - 4.0))
    }

    pub fn row_height(&self) -> f32 {
        if self.compact { LIST_ROW } else { ROW }
    }

    fn nav_button(&self, at: usize) -> Rect {
        Rect::new(MARGIN - 6.0 + at as f32 * NAV_BUTTON, self.header() + 4.0, NAV_BUTTON - 2.0, NAV - 10.0)
    }

    pub fn back(&self) -> Rect {
        self.nav_button(0)
    }

    pub fn forward(&self) -> Rect {
        self.nav_button(1)
    }

    pub fn up(&self) -> Rect {
        self.nav_button(2)
    }

    /// Where each breadcrumb goes, with the chevron before it. The first ones are left out if there
    /// isn't room, so the folder being shown always is.
    pub fn crumbs(&self, labels: &[String]) -> Vec<Option<Rect>> {
        let start = self.up().x + NAV_BUTTON + 10.0;
        let right = self.filter_pill().unwrap_or(self.gear()).x - 8.0;
        let widths: Vec<f32> = labels.iter().map(|label| label.chars().count() as f32 * 7.4 + 18.0).collect();
        let mut shown = vec![false; labels.len()];
        let mut used = 0.0;
        for at in (0..labels.len()).rev() {
            let w = widths[at] + 16.0;
            if used + w > right - start && at + 1 < labels.len() {
                break;
            }
            used += w;
            shown[at] = true;
        }
        // Room for an ellipsis where some are left out.
        let mut x = if shown.first() == Some(&false) { start + 16.0 } else { start };
        let top = self.back();
        (0..labels.len())
            .map(|at| {
                if !shown[at] {
                    return None;
                }
                let w = widths[at].min(right - x).max(0.0);
                let rect = Rect::new(x, top.y, w, top.h);
                x += w + 16.0;
                Some(rect)
            })
            .collect()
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

    /// At the end of the navigation row, as the filters aren't always there.
    pub fn gear(&self) -> Rect {
        Rect::new(self.width - MARGIN - 34.0, self.header() + 4.0, 36.0, NAV - 10.0)
    }

    /// The previews of `count` themes, in rows that fit the window.
    pub fn theme_cards(&self, count: usize) -> impl Iterator<Item = (usize, Rect)> {
        let across = (((self.width - 2.0 * MARGIN + 20.0) / (CARD_W + 20.0)) as usize).max(1);
        let top = self.top() + self.shape.heading + 8.0;
        (0..count).map(move |at| {
            let (column, row) = ((at % across) as f32, (at / across) as f32);
            (at, Rect::new(MARGIN + 4.0 + column * (CARD_W + 20.0), top + row * (CARD_H + CARD_GAP), CARD_W, CARD_H))
        })
    }

    /// Matches have column headings, to sort them by.
    pub fn has_columns(&self) -> bool {
        !self.recent && !self.settings
    }

    /// Each heading, where its words go. Size and date line up with what's under them.
    pub fn columns(&self) -> [(Order, Rect); 3] {
        let row = self.row(0, 0.0);
        let (top, h) = (self.top() + 2.0, COLUMNS - 4.0);
        let date = row.x + row.w - 14.0 - DATE_W;
        let size = date - 12.0 - SIZE_W;
        [
            (Order::Name, Rect::new(row.x + NAME_X, top, 100.0, h)),
            (Order::Size, Rect::new(size, top, SIZE_W, h)),
            (Order::Date, Rect::new(date, top, DATE_W, h)),
        ]
    }

    /// What a heading highlights when pointed at.
    pub fn column_button(r: Rect) -> Rect {
        Rect::new(r.x - 8.0, r.y, r.w + 16.0, r.h)
    }

    /// How much of a wide row the size and date take.
    pub fn details(&self) -> f32 {
        14.0 + DATE_W + 12.0 + SIZE_W
    }

    pub fn list(&self) -> Rect {
        let top = self.top()
            + if self.recent {
                self.shape.heading
            } else if self.has_columns() {
                COLUMNS
            } else {
                0.0
            };
        let left = self.left();
        Rect::new(left, top, self.width - 8.0 - left, (self.height - top - FOOTER).max(0.0))
    }

    pub fn noise(&self) -> Rect {
        Rect::new(self.width - MARGIN - 136.0, self.top() + self.shape.heading / 2.0 - 17.0, 136.0, 28.0)
    }

    pub fn max_scroll(&self, rows: usize) -> f32 {
        (rows as f32 * self.row_height() - self.list().h).max(0.0)
    }

    pub fn row(&self, index: usize, scroll: f32) -> Rect {
        let list = self.list();
        let h = self.row_height();
        Rect::new(list.x, list.y + index as f32 * h - scroll, list.w - 8.0, h)
    }

    pub fn visible(&self, rows: usize, scroll: f32) -> std::ops::Range<usize> {
        let h = self.row_height();
        let first = ((scroll / h) as usize).min(rows);
        let last = (((scroll + self.list().h) / h).ceil() as usize).min(rows);
        first..last.max(first)
    }

    /// Where a row's name is written, which the rename box covers.
    pub fn name_box(&self, row: Rect) -> Rect {
        let (x, y, h) =
            if self.compact { (row.x + 46.0, row.y + 5.0, 26.0) } else { (row.x + 58.0, row.y + 4.0, 26.0) };
        let details = if row.w > 620.0 { self.details() } else { 0.0 };
        Rect::new(x - 4.0, y, (row.x + row.w - 14.0 - details - x).max(80.0), h)
    }

    pub fn thumb(&self, rows: usize, scroll: f32) -> Option<Rect> {
        let max = self.max_scroll(rows);
        if max <= 0.0 {
            return None;
        }
        let list = self.list();
        let h = (list.h * list.h / (rows as f32 * self.row_height())).max(28.0);
        Some(Rect::new(self.width - 9.0, list.y + (list.h - h) * (scroll / max), 4.0, h))
    }

    /// `themes` is how many there are, for the settings page, `crumbs` what the breadcrumbs say and
    /// `sides` which places in the sidebar start a group.
    #[allow(clippy::too_many_arguments)]
    pub fn hit(
        &self,
        x: f32,
        y: f32,
        rows: usize,
        scroll: f32,
        clear: bool,
        themes: usize,
        crumbs: &[String],
        sides: &[bool],
    ) -> Target {
        if clear && self.clear().contains(x, y) {
            return Target::Clear;
        }
        let chips_shown = y < self.header();
        if let Some((category, _)) = self.chips().find(|(_, r)| chips_shown && r.contains(x, y)) {
            return Target::Chip(category);
        }
        if self.gear().contains(x, y) {
            return Target::Gear;
        }
        if self.filter_pill().is_some_and(|r| r.contains(x, y)) {
            return Target::Filter;
        }
        if self.has_sidebar() && x < SIDEBAR - 8.0 && y >= self.top() {
            let side = self.sides(sides).into_iter().position(|r| r.contains(x, y));
            return side.map_or(Target::None, Target::Side);
        }
        {
            for (target, r) in [(Target::Back, self.back()), (Target::Forward, self.forward()), (Target::Up, self.up())]
            {
                if r.contains(x, y) {
                    return target;
                }
            }
            let crumb = self.crumbs(crumbs).into_iter().position(|r| r.is_some_and(|r| r.contains(x, y)));
            if let Some(at) = crumb {
                return Target::Crumb(at);
            }
        }
        if self.settings {
            let card = self.theme_cards(themes).find(|(_, card)| card.contains(x, y));
            return card.map_or(Target::None, |(at, _)| Target::Theme(at));
        }
        if self.recent && self.noise().contains(x, y) {
            return Target::Noise;
        }
        if self.has_columns()
            && let Some((order, _)) = self.columns().into_iter().find(|(_, r)| Self::column_button(*r).contains(x, y))
        {
            return Target::Sort(order);
        }
        let list = self.list();
        if !list.contains(x, y) {
            return Target::None;
        }
        if x >= self.width - 14.0 && self.max_scroll(rows) > 0.0 {
            return Target::Scrollbar;
        }
        let row = ((y - list.y + scroll) / self.row_height()) as usize;
        if row < rows { Target::Row(row) } else { Target::None }
    }
}
