//! Geometry in DIPs, shared by painting and hit testing.

use everywhere::query::Category;
use everywhere::sort::Order;

use super::theme::Shape;

pub const MARGIN: f32 = 16.0;
pub const ROW: f32 = 54.0;
/// A row in a folder, which needs no second line for where it is.
pub const LIST_ROW: f32 = 36.0;
/// The back, forward and up buttons and the breadcrumbs.
pub const NAV: f32 = 44.0;
/// Each button in it, and the room between them, as in the Files app.
const NAV_BUTTON: f32 = 36.0;
const NAV_BUTTON_H: f32 = 32.0;
const NAV_GAP: f32 = 4.0;
/// The places down the left, as in Explorer, and the narrowest window that has room for them.
pub const SIDEBAR: f32 = 220.0;
const SIDEBAR_FROM: f32 = 860.0;
const SIDE_ROW: f32 = 32.0;
/// Between groups of places, with a line across the middle.
pub const SIDE_GAP: f32 = 17.0;
pub const FOOTER: f32 = 36.0;
/// The column headings over matches.
pub const COLUMNS: f32 = 36.0;
/// Where a row's name starts, after its icon, in tall rows and in a folder's short ones.
const NAME_X: f32 = 62.0;
const LIST_NAME_X: f32 = 48.0;
const SIZE_W: f32 = 80.0;
const DATE_W: f32 = 104.0;
/// A card in a folder shown as cards: its narrowest, how tall it is and the room between cards.
const GRID_W: f32 = 112.0;
const GRID_H: f32 = 132.0;
const GRID_GAP: f32 = 6.0;
/// Room above the first line of cards and below the last.
const GRID_PAD: f32 = 4.0;
/// Where a card's name starts, under its icon.
pub const GRID_NAME_Y: f32 = 82.0;
/// How many switches the settings page has, under the themes.
pub const SWITCHES: usize = 2;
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
    /// A switch on the settings page, counted from the first.
    Switch(usize),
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
    /// Shows a folder as cards, or with false as a list.
    Cards(bool),
    /// The chosen filter, shown while the filters are hidden. Clicking it clears it.
    Filter,
}

#[derive(Debug, Clone, Copy)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    /// Showing recent changes.
    pub recent: bool,
    /// Showing the settings instead of a list.
    pub settings: bool,
    /// The theme's sizes.
    pub shape: &'static Shape,
    /// Showing a folder, in short rows.
    pub compact: bool,
    /// Showing a folder as cards rather than rows.
    pub cards: bool,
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
        if self.has_sidebar() { SIDEBAR + 4.0 } else { 8.0 }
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
                let r = Rect::new(8.0, y, SIDEBAR - 22.0, SIDE_ROW);
                y += SIDE_ROW;
                r
            })
            .collect()
    }

    /// The chosen filter, by the gear, while the filters are hidden.
    pub fn filter_pill(&self) -> Option<Rect> {
        let filter = self.filter.filter(|_| self.chips < 1.0)?;
        let w = filter.label().len() as f32 * 7.0 + 44.0;
        let next = self.views().map_or(self.gear(), |(list, _)| list);
        Some(Rect::new(next.x - 8.0 - w, next.y + 2.0, w, next.h - 4.0))
    }

    /// The list and cards buttons by the gear, while showing a folder.
    pub fn views(&self) -> Option<(Rect, Rect)> {
        if !self.compact {
            return None;
        }
        let gear = self.gear();
        let cards = Rect { x: gear.x - 8.0 - NAV_BUTTON, ..gear };
        Some((Rect { x: cards.x - NAV_BUTTON, ..cards }, cards))
    }

    /// The height of a row, or of a line of cards with the room under it.
    pub fn row_height(&self) -> f32 {
        if self.cards {
            GRID_H + GRID_GAP
        } else if self.compact {
            LIST_ROW
        } else {
            ROW
        }
    }

    /// How many cards fit side by side, or 1 for rows.
    pub fn across(&self) -> usize {
        if !self.cards {
            return 1;
        }
        let room = self.list().w - 8.0;
        (((room + GRID_GAP) / (GRID_W + GRID_GAP)) as usize).max(1)
    }

    /// How tall all of `rows` are together.
    fn content(&self, rows: usize) -> f32 {
        let lines = rows.div_ceil(self.across()) as f32;
        if self.cards { lines * self.row_height() - GRID_GAP + 2.0 * GRID_PAD } else { lines * self.row_height() }
    }

    fn nav_button(&self, at: usize) -> Rect {
        let y = self.header() + (NAV - NAV_BUTTON_H) / 2.0;
        Rect::new(MARGIN + at as f32 * (NAV_BUTTON + NAV_GAP), y, NAV_BUTTON, NAV_BUTTON_H)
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
        let start = self.up().x + NAV_BUTTON + 12.0;
        let next = self.views().map(|(list, _)| list);
        let noise = (self.recent && !self.settings).then_some(self.noise());
        let right = self.filter_pill().or(next).or(noise).unwrap_or(self.gear()).x - 8.0;
        let widths: Vec<f32> = labels.iter().map(|label| label.chars().count() as f32 * 7.4 + 20.0).collect();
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
        let y = self.header() + (NAV - NAV_BUTTON_H) / 2.0;
        Rect::new(self.width - MARGIN - NAV_BUTTON, y, NAV_BUTTON, NAV_BUTTON_H)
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

    /// The rows of the switches under the themes.
    pub fn switches(&self, themes: usize) -> impl Iterator<Item = (usize, Rect)> {
        let across = (((self.width - 2.0 * MARGIN + 20.0) / (CARD_W + 20.0)) as usize).max(1);
        let rows = themes.div_ceil(across) as f32;
        let top = self.top() + self.shape.heading + 8.0 + rows * (CARD_H + CARD_GAP);
        let w = (self.width - 2.0 * MARGIN - 8.0).min(CARD_W * 2.0 + 20.0);
        (0..SWITCHES).map(move |at| (at, Rect::new(MARGIN + 4.0, top + at as f32 * 52.0, w, 48.0)))
    }

    /// Lists have column headings, to sort them by.
    pub fn has_columns(&self) -> bool {
        !self.settings
    }

    /// Each heading, where its words go. Size and date line up with what's under them.
    pub fn columns(&self) -> [(Order, Rect); 3] {
        let row = self.strip();
        let (top, h) = (self.list().y - COLUMNS + 3.0, COLUMNS - 8.0);
        let date = row.x + row.w - 14.0 - DATE_W;
        let size = date - 12.0 - SIZE_W;
        let name = if self.cards {
            12.0
        } else if self.compact {
            LIST_NAME_X
        } else {
            NAME_X
        };
        [
            (Order::Name, Rect::new(row.x + name, top, 100.0, h)),
            (Order::Size, Rect::new(size, top, SIZE_W, h)),
            (Order::Date, Rect::new(date, top, DATE_W, h)),
        ]
    }

    /// What a heading highlights when pointed at.
    pub fn column_button(r: Rect) -> Rect {
        Rect::new(r.x - 8.0, r.y, r.w + 16.0, r.h)
    }

    /// The line under the headings.
    pub fn column_rule(&self) -> Rect {
        let row = self.strip();
        Rect::new(row.x + 8.0, self.list().y - 3.0, row.w - 16.0, 1.0)
    }

    /// What a pointed-at or chosen row fills, a little inside it so neighbours stay apart.
    pub fn highlight(&self, row: Rect) -> Rect {
        if self.compact {
            Rect::new(row.x, row.y + 2.0, row.w, row.h - 4.0)
        } else {
            Rect::new(row.x, row.y + 5.0, row.w, row.h - 8.0)
        }
    }

    /// How much of a wide row the size and date take.
    pub fn details(&self) -> f32 {
        14.0 + DATE_W + 12.0 + SIZE_W
    }

    pub fn list(&self) -> Rect {
        let top = self.top() + if self.has_columns() { COLUMNS } else { 0.0 };
        let left = self.left();
        Rect::new(left, top, self.width - 8.0 - left, (self.height - top - FOOTER).max(0.0))
    }

    /// The app noise switch, by the gear while showing recent changes.
    pub fn noise(&self) -> Rect {
        let gear = self.gear();
        Rect::new(gear.x - 8.0 - 136.0, gear.y, 136.0, gear.h)
    }

    pub fn max_scroll(&self, rows: usize) -> f32 {
        (self.content(rows) - self.list().h).max(0.0)
    }

    /// The width of the list, a row high, for what lines up with all of it.
    fn strip(&self) -> Rect {
        let list = self.list();
        Rect::new(list.x, list.y, list.w - 8.0, self.row_height())
    }

    /// Row `index`, or its card.
    pub fn row(&self, index: usize, scroll: f32) -> Rect {
        let list = self.list();
        let h = self.row_height();
        if !self.cards {
            return Rect::new(list.x, list.y + index as f32 * h - scroll, list.w - 8.0, h);
        }
        let across = self.across();
        let w = (list.w - 8.0 - GRID_GAP * (across - 1) as f32) / across as f32;
        let (column, line) = ((index % across) as f32, (index / across) as f32);
        Rect::new(list.x + column * (w + GRID_GAP), list.y + GRID_PAD + line * h - scroll, w, GRID_H)
    }

    pub fn visible(&self, rows: usize, scroll: f32) -> std::ops::Range<usize> {
        let (h, across) = (self.row_height(), self.across());
        let pad = if self.cards { GRID_PAD } else { 0.0 };
        let first = (((scroll - pad).max(0.0) / h) as usize * across).min(rows);
        let last = (((scroll + self.list().h) / h).ceil() as usize * across).min(rows);
        first..last.max(first)
    }

    /// Where a row's name is written, which the rename box covers.
    pub fn name_box(&self, row: Rect) -> Rect {
        if self.cards {
            return Rect::new(row.x + 4.0, row.y + GRID_NAME_Y - 4.0, row.w - 8.0, 26.0);
        }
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
        let h = (list.h * list.h / self.content(rows)).max(28.0);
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
        if let Some((list, cards)) = self.views() {
            if list.contains(x, y) {
                return Target::Cards(false);
            }
            if cards.contains(x, y) {
                return Target::Cards(true);
            }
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
            if let Some((at, _)) = self.switches(themes).find(|(_, row)| row.contains(x, y)) {
                return Target::Switch(at);
            }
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
        if self.cards {
            let line = ((y - list.y - GRID_PAD + scroll).max(0.0) / self.row_height()) as usize;
            let across = self.across();
            return (line * across..((line + 1) * across).min(rows))
                .find(|&at| self.row(at, scroll).contains(x, y))
                .map_or(Target::None, Target::Row);
        }
        let row = ((y - list.y + scroll) / self.row_height()) as usize;
        if row < rows { Target::Row(row) } else { Target::None }
    }
}
