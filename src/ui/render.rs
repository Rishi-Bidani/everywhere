//! What the window looks like. The theme draws the shapes and picks the colors.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

use everywhere::engine::{SORT_LIMIT, Status};
use everywhere::query::{Category, Query};
use everywhere::recent;
use everywhere::scan::wide;
use everywhere::search::Hit;
use everywhere::sort::{Order, Sort};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows::core::{PCWSTR, Result};

use super::browse::Side;
use super::canvas::{Align, Canvas};
use super::format;
use super::layout::{FOOTER, GRID_NAME_Y, Layout, MARGIN, NAV, Rect, SIDE_GAP, SIDEBAR, Target};
use super::lettering::Lettering;
use super::shell::Meta;
use super::theme::{self, Color, Palette, Shape, THEMES, Theme};

pub struct View<'a> {
    pub layout: Layout,
    pub theme: &'static dyn Theme,
    pub palette: &'static Palette,
    /// Whether Windows is dark, which not every theme follows.
    pub dark: bool,
    pub category: Category,
    pub sort: Sort,
    pub hover: Target,
    /// When each hit changed, for recent changes.
    pub changed: Option<&'a [u64]>,
    pub noise: bool,
    /// Holding back newer changes.
    pub paused: bool,
    pub wobble: f32,
    /// Recent changes are still being found.
    pub gathering: bool,
    pub has_text: bool,
    pub hits: &'a [Hit],
    pub query: Option<&'a Query>,
    pub total: usize,
    pub elapsed_ms: f32,
    pub selected: Option<usize>,
    pub scroll: f32,
    pub status: Status,
    /// How many of how many matches have been read from disk, while sorting by size or date.
    pub sorting: Option<(usize, usize)>,
    pub items: usize,
    pub meta: &'a HashMap<String, Option<Meta>>,
    /// Rows picked with Ctrl or Shift, which are selected instead of `selected` when there are any.
    pub marked: &'a BTreeSet<usize>,
    pub crumbs: &'a [String],
    /// The places down the left, and which one the window is at.
    pub sides: &'a [Side],
    pub side_at: Option<usize>,
    /// Whether there is somewhere to go back, forward and up to.
    pub can_go: (bool, bool, bool),
    /// When showing a folder rather than matches.
    pub listing: Option<Listing<'a>>,
    /// The folder being searched in, if not everywhere.
    pub inside: Option<&'a str>,
    /// Said in the footer for a moment.
    pub notice: Option<&'a str>,
    /// How many there are and how many are picked.
    pub summary: Option<String>,
    /// The row being renamed, whose name the rename box covers.
    pub renaming: Option<usize>,
    /// Icons in their kind's color, or all in the color for other files.
    pub colored: bool,
    /// Hidden files and app noise drawn faint.
    pub fade: bool,
}

impl View<'_> {
    /// The color for a file's icon, by its kind and lowercase extension.
    fn flavor(&self, kind: Category, extension: Option<&str>) -> Color {
        match extension {
            _ if !self.colored => self.palette.flavors.other,
            Some("pdf") => self.palette.flavors.pdf,
            _ => self.palette.flavor(kind),
        }
    }

    /// Whether a row is something that would rather be hidden, shown faint.
    fn faded(&self, at: usize) -> bool {
        if !self.fade {
            return false;
        }
        if let Some(listing) = &self.listing {
            return listing.sizes.get(at).copied().flatten().is_some_and(|meta| meta.hidden);
        }
        let Some(hit) = self.hits.get(at) else { return false };
        let path = hit.path();
        self.meta.get(&path).copied().flatten().is_some_and(|meta| meta.hidden) || recent::is_noise(&path, hit.is_dir)
    }
}

/// What only a folder's rows have.
pub struct Listing<'a> {
    pub sizes: &'a [Option<Meta>],
    /// Shown instead of names, for drives.
    pub labels: &'a [Option<String>],
    /// Shown instead of sizes, for drives.
    pub notes: &'a [Option<String>],
    /// Drawn instead of the usual icon, for drives and known folders.
    pub icons: &'a [Option<&'static str>],
    /// How many entries each subfolder holds, by name.
    pub counts: &'a HashMap<String, usize>,
    pub loading: bool,
    pub failed: Option<&'a str>,
}

struct Fonts {
    name: HFONT,
    marked: HFONT,
    body: HFONT,
    small: HFONT,
    chip: HFONT,
    icon: HFONT,
    search_icon: HFONT,
    /// The arrow by the sorted column.
    arrow: HFONT,
    /// Back, forward and up.
    nav: HFONT,
    /// Beside each place in the sidebar.
    place: HFONT,
    /// On a card.
    big: HFONT,
}

impl Fonts {
    fn new(scale: f32, shape: &Shape) -> Self {
        let make = |family: &str, size: f32, weight: i32, quality: FONT_QUALITY| {
            let family = wide(family);
            // SAFETY: the name is NUL-terminated and copied; deleted in Drop.
            unsafe {
                CreateFontW(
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
                    quality,
                    0,
                    PCWSTR(family.as_ptr()),
                )
            }
        };
        let typeface = &shape.fonts;
        let (regular, semibold, icons) = (typeface.regular, typeface.strong, "Segoe Fluent Icons");
        let search_icon = if shape.search_bold { 700 } else { 400 };
        Self {
            name: make(semibold, 14.0, 600, CLEARTYPE_QUALITY),
            marked: make(typeface.heavy, 14.0, typeface.heavy_weight, CLEARTYPE_QUALITY),
            body: make(regular, 14.0, 400, CLEARTYPE_QUALITY),
            small: make(regular, 12.0, 400, CLEARTYPE_QUALITY),
            chip: make(semibold, 12.5, 600, CLEARTYPE_QUALITY),
            // Color fringes spoil icons.
            icon: make(icons, 17.0, 400, ANTIALIASED_QUALITY),
            search_icon: make(icons, shape.search_text + 2.0, search_icon, ANTIALIASED_QUALITY),
            arrow: make(icons, 10.0, 400, ANTIALIASED_QUALITY),
            nav: make(icons, 14.0, 400, ANTIALIASED_QUALITY),
            place: make(icons, 16.0, 400, ANTIALIASED_QUALITY),
            big: make(icons, 40.0, 400, ANTIALIASED_QUALITY),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        let fonts = [
            self.name,
            self.marked,
            self.body,
            self.small,
            self.chip,
            self.icon,
            self.search_icon,
            self.arrow,
            self.nav,
            self.place,
            self.big,
        ];
        for font in fonts {
            // SAFETY: created in `new`, and no longer selected into any context.
            let _ = unsafe { DeleteObject(font.into()) };
        }
    }
}

struct Words {
    none: Lettering,
    settings: Lettering,
}

pub struct Renderer {
    canvas: Canvas,
    fonts: Fonts,
    /// The theme the words were made for.
    theme: &'static str,
    words: Words,
}

impl Renderer {
    pub fn new(window: HWND, scale: f32, theme: &dyn Theme) -> Result<Self> {
        let canvas = Canvas::new(client(window)?.right.max(1), scale)?;
        let shape = theme.shape();
        let (heavy, weight) = (shape.fonts.heavy, shape.fonts.heavy_weight);
        let size = shape.title_size;
        let words = Words {
            none: Lettering::new(shape.empty_title, heavy, weight, size + 2.0, scale, shape.drips)?,
            settings: Lettering::new("Settings", heavy, weight, size, scale, shape.drips)?,
        };
        Ok(Self { canvas, fonts: Fonts::new(scale, shape), theme: theme.id(), words })
    }

    pub fn paint(&mut self, window: HWND, dc: HDC, dirty: RECT, scale: f32, view: &View) -> Result<()> {
        let width = client(window)?.right.max(1);
        if !self.canvas.fits(width, scale) || self.theme != view.theme.id() {
            *self = Self::new(window, scale, view.theme)?;
        }
        let (fonts, words) = (&self.fonts, &self.words);
        self.canvas.paint(dc, dirty, view.palette.background, |canvas| Painter { canvas, fonts, words, view }.draw());
        Ok(())
    }
}

fn client(window: HWND) -> Result<RECT> {
    let mut client = RECT::default();
    // SAFETY: `client` is a valid out-pointer.
    unsafe { GetClientRect(window, &mut client)? };
    Ok(client)
}

struct Painter<'a> {
    canvas: &'a mut Canvas,
    fonts: &'a Fonts,
    words: &'a Words,
    view: &'a View<'a>,
}

impl Painter<'_> {
    fn draw(&mut self) {
        let view = self.view;
        let window = Rect::new(0.0, 0.0, view.layout.width, view.layout.height);
        view.theme.backdrop(self.canvas, view.palette, window, view.layout.search(), view.layout.top());
        self.header();
        if self.view.layout.settings {
            self.settings();
            self.footer();
            return;
        }
        self.nav();
        if self.view.layout.has_sidebar() {
            self.sidebar();
        }
        if self.view.layout.recent && !self.view.layout.settings {
            self.noise();
        }
        if self.view.layout.has_columns() {
            self.columns();
        }
        if self.view.hits.is_empty() {
            self.empty();
        } else {
            let list = self.view.layout.list();
            let (fonts, words, view) = (self.fonts, self.words, self.view);
            self.canvas.clipped(list, |canvas| Painter { canvas, fonts, words, view }.results());
        }
        self.footer();
    }

    /// A corner radius, as round as the theme likes.
    fn round(&self, radius: f32) -> f32 {
        radius * self.view.theme.shape().rounding
    }

    /// A line of body text next to `title` drawn at `top`, sharing its baseline.
    fn beside(&self, title: &Lettering, top: f32, x: f32, right: f32) -> Rect {
        // Body text centered in 28 DIPs sits about 19.5 DIPs down.
        let y = top + title.baseline as f32 / self.canvas.scale() - 19.5;
        Rect::new(x, y, right - x, 28.0)
    }

    fn text(&mut self, text: &str, font: HFONT, r: Rect, color: Color, align: Align) {
        if self.canvas.shows(r) {
            let text: Vec<u16> = text.encode_utf16().collect();
            self.canvas.text(&text, font, r, color, align);
        }
    }

    /// A name with the matched parts standing out.
    fn name(&mut self, text: &str, r: Rect, marks: &[Range<usize>], color: Color, marked: Color) {
        let right = r.x + r.w;
        let mut x = r.x;
        let mut at = 0;
        for piece in marks.iter().cloned().chain(std::iter::once(text.len()..text.len())) {
            let styles = [(at..piece.start, self.fonts.name, color), (piece.clone(), self.fonts.marked, marked)];
            for (range, font, color) in styles {
                if range.is_empty() || x >= right {
                    continue;
                }
                let wide: Vec<u16> = text[range].encode_utf16().collect();
                self.canvas.text(&wide, font, Rect::new(x, r.y, right - x, r.h), color, Align::Left);
                x += self.canvas.measure(&wide, font);
            }
            at = piece.end;
        }
    }

    fn header(&mut self) {
        let view = self.view;
        if !self.canvas.shows(Rect::new(0.0, 0.0, view.layout.width, view.layout.header())) {
            return;
        }
        let palette = view.palette;
        let field = view.layout.search();
        // With the filters hidden, nothing long hangs from the bar over what's under it.
        let chips_end = match view.layout.chips {
            1.0 => view.layout.chips().last().map_or(0.0, |(_, chip)| chip.x + chip.w + 12.0),
            _ => f32::MAX,
        };
        view.theme.search_bar(self.canvas, palette, field, chips_end, view.wobble);

        let icon = Rect::new(field.x + field.h / 2.0 - 18.0, field.y, 36.0, field.h);
        self.text("\u{e721}", self.fonts.search_icon, icon, palette.on_field, Align::Center);
        if view.has_text {
            let clear = view.layout.clear();
            let cross = view.theme.clear_button(self.canvas, palette, clear, view.hover == Target::Clear);
            self.text("\u{e711}", self.fonts.icon, clear, cross, Align::Center);
        }

        // They open downwards as something is typed.
        let top = view.layout.shape.chips_top;
        let shown = Rect::new(0.0, top, view.layout.width, view.layout.header() - top);
        if shown.h > 0.5 {
            let (fonts, words) = (self.fonts, self.words);
            self.canvas.clipped(shown, |canvas| Painter { canvas, fonts, words, view }.chips());
        }
    }

    /// The filters.
    fn chips(&mut self) {
        let view = self.view;
        let palette = view.palette;
        for (category, chip) in view.layout.chips() {
            let color = if category == view.category {
                let (back, label) = if category == Category::All {
                    (palette.all, palette.on_all)
                } else {
                    (palette.flavor(category), palette.on_flavor)
                };
                view.theme.chip(self.canvas, palette, chip, back);
                label
            } else if view.hover == Target::Chip(category) {
                self.canvas.fill(chip, self.round(14.0), palette.hover, 1.0);
                palette.text
            } else {
                palette.muted
            };
            self.text(category.label(), self.fonts.chip, chip, color, Align::Center);
        }
    }

    /// Settings, and the chosen filter while the filters are hidden.
    fn gear(&mut self) {
        let view = self.view;
        let palette = view.palette;
        if let (Some(pill), Some(filter)) = (view.layout.filter_pill(), view.layout.filter) {
            view.theme.chip(self.canvas, palette, pill, palette.flavor(filter));
            let label = Rect { w: pill.w - 22.0, ..pill };
            self.text(filter.label(), self.fonts.chip, label, palette.on_flavor, Align::Center);
            let cross = Rect::new(pill.x + pill.w - 26.0, pill.y, 20.0, pill.h);
            self.text("\u{e711}", self.fonts.arrow, cross, palette.on_flavor, Align::Center);
        }
        let gear = view.layout.gear();
        let color = if view.layout.settings {
            view.theme.chip(self.canvas, palette, gear, palette.all);
            palette.on_all
        } else if view.hover == Target::Gear {
            self.canvas.fill(gear, self.round(6.0), palette.hover, 1.0);
            palette.text
        } else {
            palette.muted
        };
        self.text("\u{e713}", self.fonts.icon, gear, color, Align::Center);
    }

    /// Back, forward and up, then where the window is.
    fn nav(&mut self) {
        let (view, fonts) = (self.view, self.fonts);
        let (layout, palette) = (view.layout, view.palette);
        if !self.canvas.shows(Rect::new(0.0, layout.header(), layout.width, NAV)) {
            return;
        }
        let dim = blend(palette.muted, palette.background, 0.55);
        self.gear();
        let (back, forward, up) = view.can_go;
        let buttons = [
            (Target::Back, layout.back(), "\u{e72b}", back),
            (Target::Forward, layout.forward(), "\u{e72a}", forward),
            (Target::Up, layout.up(), "\u{e74a}", up),
        ];
        for (target, r, glyph, enabled) in buttons {
            let color = if !enabled {
                dim
            } else if view.hover == target {
                self.canvas.fill(r, self.round(6.0), palette.hover, 1.0);
                palette.text
            } else {
                palette.muted
            };
            self.text(glyph, fonts.nav, r, color, Align::Center);
        }
        if let Some((list, cards)) = layout.views() {
            for (shows_cards, r, glyph) in [(false, list, "\u{e8fd}"), (true, cards, "\u{f0e2}")] {
                let color = if layout.cards == shows_cards {
                    self.canvas.fill(r, self.round(6.0), palette.hover, 1.0);
                    palette.text
                } else if view.hover == Target::Cards(shows_cards) {
                    self.canvas.fill(r, self.round(6.0), palette.hover, 0.6);
                    palette.text
                } else {
                    palette.muted
                };
                self.text(glyph, fonts.nav, r, color, Align::Center);
            }
        }

        let crumbs = layout.crumbs(view.crumbs);
        let last = crumbs.len().saturating_sub(1);
        let first = crumbs.iter().position(Option::is_some).unwrap_or(0);
        for (at, r) in crumbs.into_iter().enumerate() {
            let Some(r) = r else { continue };
            if at > 0 {
                let chevron = Rect::new(r.x - 15.0, r.y, 14.0, r.h);
                let glyph = if at == first { "\u{2026}" } else { "\u{e76c}" };
                let font = if at == first { fonts.body } else { fonts.arrow };
                self.text(glyph, font, chevron, palette.muted, Align::Center);
            }
            let color = if view.hover == Target::Crumb(at) {
                self.canvas.fill(r, self.round(6.0), palette.hover, 1.0);
                palette.text
            } else if at == last {
                palette.text
            } else {
                palette.muted
            };
            let font = if at == last { fonts.chip } else { fonts.body };
            self.text(&format::safe(&view.crumbs[at]), font, r, color, Align::Center);
        }
    }

    /// Places to go, as down the left of Explorer.
    fn sidebar(&mut self) {
        let (view, fonts) = (self.view, self.fonts);
        let (layout, palette) = (view.layout, view.palette);
        let top = layout.top();
        let area = Rect::new(0.0, top, SIDEBAR, layout.height - top - FOOTER);
        if !self.canvas.shows(area) {
            return;
        }
        let groups: Vec<bool> = view.sides.iter().map(|side| side.group).collect();
        let rows = layout.sides(&groups);
        self.canvas.clipped(area, |canvas| {
            let mut painter = Painter { canvas, fonts, words: self.words, view };
            for (at, (side, r)) in view.sides.iter().zip(rows).enumerate() {
                if side.group && at > 0 {
                    let rule = Rect::new(r.x + 8.0, r.y - (SIDE_GAP + 1.0) / 2.0, r.w - 16.0, 1.0);
                    painter.canvas.fill(rule, 0.0, palette.hover, 1.0);
                }
                let fill = Rect::new(r.x, r.y + 2.0, r.w, r.h - 4.0);
                let here = view.side_at == Some(at);
                if here {
                    painter.canvas.fill(fill, painter.round(6.0), palette.hover, 1.0);
                    let mark = Rect::new(fill.x, fill.y + fill.h / 2.0 - 8.0, 3.0, 16.0);
                    painter.canvas.fill(mark, 1.5, palette.accent, 1.0);
                } else if view.hover == Target::Side(at) {
                    painter.canvas.fill(fill, painter.round(6.0), palette.hover, 0.6);
                }
                let icon = if here { palette.accent } else { palette.muted };
                let glyph = Rect::new(r.x + 12.0, r.y, 18.0, r.h);
                painter.text(side.icon, fonts.place, glyph, icon, Align::Center);
                let label = Rect::new(r.x + 42.0, r.y, r.w - 48.0, r.h);
                painter.text(&format::safe(&side.label), fonts.body, label, palette.text, Align::Left);
            }
        });
        // A hairline between the places and the list.
        let line = Rect::new(SIDEBAR - 6.0, top + 6.0, 1.0, area.h - 12.0);
        self.canvas.fill(line, 0.0, palette.hover, 1.0);
    }

    /// Each theme drawn small, as it would look now.
    fn settings(&mut self) {
        let (view, fonts) = (self.view, self.fonts);
        let palette = view.palette;
        let title = &self.words.settings;
        let top = view.layout.top();
        self.canvas.lettering(title, MARGIN + 4.0, top, palette.title);
        let x = MARGIN + 18.0 + title.width as f32 / self.canvas.scale();
        let about = "Pick a theme. Light or dark follows Windows";
        let line = self.beside(title, top, x, view.layout.width - MARGIN);
        self.text(about, fonts.body, line, palette.muted, Align::Left);

        for (at, card) in view.layout.theme_cards(THEMES.len()) {
            let theme = THEMES[at];
            let current = theme.id() == view.theme.id();
            let ring = Rect::new(card.x - 4.0, card.y - 4.0, card.w + 8.0, card.h + 8.0);
            if current {
                self.canvas.fill(ring, self.round(14.0), palette.accent, 1.0);
            } else if view.hover == Target::Theme(at) {
                self.canvas.fill(ring, self.round(14.0), palette.muted, 1.0);
            }
            let (fonts, words) = (self.fonts, self.words);
            self.canvas.clipped(card, |canvas| Painter { canvas, fonts, words, view }.preview(theme, card));
            let label = Rect::new(card.x, card.y + card.h + 10.0, card.w, 22.0);
            self.text(theme.name(), fonts.name, label, palette.text, Align::Left);
            if current {
                self.text("In use", fonts.chip, label, palette.accent, Align::Right);
            }
        }

        let switches = [
            ("Colored icons", "Files and folders in their kind's color", view.colored),
            ("Fade hidden items", "Hidden and system files, and app noise, drawn faint", view.fade),
        ];
        for ((title, about, on), (at, row)) in switches.into_iter().zip(view.layout.switches(THEMES.len())) {
            self.switch(row, title, about, on, view.hover == Target::Switch(at));
        }
    }

    /// A setting's row, with a switch at its end filled with the accent when on.
    fn switch(&mut self, row: Rect, title: &str, about: &str, on: bool, hover: bool) {
        let (palette, fonts) = (self.view.palette, self.fonts);
        if hover {
            self.canvas.fill(row, self.round(8.0), palette.hover, 1.0);
        }
        let words = Rect::new(row.x + 12.0, row.y + 4.0, row.w - 80.0, 22.0);
        self.text(title, fonts.name, words, palette.text, Align::Left);
        self.text(about, fonts.small, Rect { y: words.y + 20.0, h: 19.0, ..words }, palette.muted, Align::Left);
        let track = Rect::new(row.x + row.w - 12.0 - 40.0, row.y + row.h / 2.0 - 10.0, 40.0, 20.0);
        let (back, knob) = if on { (palette.accent, palette.background) } else { (palette.muted, palette.background) };
        self.canvas.fill(track, self.round(10.0), back, 1.0);
        let x = if on { track.x + track.w - 17.0 } else { track.x + 3.0 };
        self.canvas.fill(Rect::new(x, track.y + 3.0, 14.0, 14.0), self.round(7.0), knob, 1.0);
    }

    fn preview(&mut self, theme: &dyn Theme, card: Rect) {
        let p = theme.palette(self.view.dark);
        self.canvas.fill(card, 10.0 * theme.shape().rounding, p.background, 1.0);
        let field = Rect::new(card.x + 12.0, card.y + 12.0, card.w - 24.0, 30.0);
        theme.backdrop(self.canvas, p, card, field, field.y + field.h + 44.0);
        theme.search_bar(self.canvas, p, field, f32::MAX, 0.0);
        self.text(
            "\u{e721}",
            self.fonts.icon,
            Rect::new(field.x + 6.0, field.y, 24.0, field.h),
            p.on_field,
            Align::Center,
        );
        theme.chip(self.canvas, p, Rect::new(card.x + 12.0, card.y + 62.0, 30.0, 16.0), p.all);
        let flavors = [Category::Code, Category::Documents]
            .map(|kind| if self.view.colored { p.flavor(kind) } else { p.flavors.other });
        for (at, flavor) in flavors.into_iter().enumerate() {
            let row = Rect::new(card.x + 6.0, card.y + 84.0 + at as f32 * 30.0, card.w - 12.0, 30.0);
            let selected = at == 0;
            if selected {
                theme.selection(self.canvas, p, row);
            }
            let tile = Rect::new(row.x + 8.0, row.y + 6.0, 20.0, 16.0);
            let color = p.selected_tile.filter(|_| selected).unwrap_or(flavor);
            theme.tile(self.canvas, tile, color, Some(0), at as u32);
            let (name, folder) = if selected { (p.on_selection, p.on_selection) } else { (p.text, p.muted) };
            self.canvas.fill(Rect::new(tile.x + 30.0, row.y + 7.0, 74.0, 6.0), 3.0, name, 1.0);
            self.canvas.fill(Rect::new(tile.x + 30.0, row.y + 16.0, 112.0, 5.0), 2.5, folder, 0.7);
        }
        theme.footer(self.canvas, p, Rect::new(card.x, card.y + card.h - 14.0, card.w, 14.0));
    }

    /// The switch for app noise in recent changes.
    fn noise(&mut self) {
        let (view, fonts) = (self.view, self.fonts);
        let palette = view.palette;
        let toggle = view.layout.noise();
        let label = if view.noise { "Hide app noise" } else { "Show app noise" };
        let color = if view.hover == Target::Noise {
            self.canvas.fill(toggle, self.round(14.0), palette.hover, 1.0);
            palette.text
        } else {
            palette.muted
        };
        self.text(label, fonts.chip, toggle, color, Align::Center);
    }

    /// Name, size and date, each sorting by itself when clicked.
    fn columns(&mut self) {
        let (view, fonts) = (self.view, self.fonts);
        let palette = view.palette;
        for (order, r) in view.layout.columns() {
            let label = match order {
                Order::Name => "Name",
                Order::Size => "Size",
                _ if view.layout.recent => "Changed",
                _ => "Date modified",
            };
            let sorted = view.sort.by == order;
            let color = if view.hover == Target::Sort(order) {
                self.canvas.fill(Layout::column_button(r), self.round(6.0), palette.hover, 1.0);
                palette.text
            } else if sorted {
                palette.text
            } else {
                palette.muted
            };
            let right = order != Order::Name;
            self.text(label, fonts.chip, r, color, if right { Align::Right } else { Align::Left });
            if sorted {
                let wide: Vec<u16> = label.encode_utf16().collect();
                let width = self.canvas.measure(&wide, fonts.chip);
                let x = if right { r.x + r.w - width - 14.0 } else { r.x + width + 4.0 };
                let arrow = if view.sort.descending { "\u{e70d}" } else { "\u{e70e}" };
                self.text(arrow, fonts.arrow, Rect::new(x, r.y, 10.0, r.h), palette.accent, Align::Center);
            }
        }
        self.canvas.fill(view.layout.column_rule(), 0.0, palette.hover, 1.0);
    }

    fn empty(&mut self) {
        let (view, fonts) = (self.view, self.fonts);
        let list = view.layout.list();
        let middle = list.y + list.h / 2.0;
        let line = Rect::new(list.x, middle + 22.0, list.w, 24.0);
        if let Some(listing) = &view.listing {
            let hint = if listing.loading {
                "Opening…".to_owned()
            } else if let Some(why) = listing.failed {
                why.to_owned()
            } else if view.category != Category::All {
                format!("Nothing here passes the {} filter", view.category.label())
            } else {
                "This folder is empty".to_owned()
            };
            self.text(&hint, fonts.body, Rect { y: middle - 12.0, ..line }, view.palette.muted, Align::Center);
            return;
        }
        if view.layout.recent {
            if view.changed.is_some() {
                let hint = match view.status {
                    Status::Indexing | Status::Loading => "Recent changes appear once indexing is done",
                    _ if view.gathering => "Gathering what changed lately…",
                    _ => "No recent changes here yet",
                };
                self.text(hint, fonts.body, line, view.palette.muted, Align::Center);
            }
            return;
        }
        // No query means the first results have not arrived yet.
        if view.query.is_none() {
            return;
        }
        let title = &self.words.none;
        let x = list.x + (list.w - title.width as f32 / self.canvas.scale()) / 2.0;
        self.canvas.lettering(title, x, middle - 46.0, view.palette.title);
        let hint = match (view.status, view.category) {
            (Status::Indexing, _) => "No matches yet. Still indexing, so it may turn up in a moment",
            _ if view.inside.is_some() => "No matches in this folder. Alt+Home searches everywhere",
            (_, Category::All) => "No matches. Try fewer words or a wildcard",
            _ => "No matches. Try the All filter or fewer words",
        };
        self.text(hint, fonts.body, line, view.palette.muted, Align::Center);
    }

    fn results(&mut self) {
        let (view, fonts) = (self.view, self.fonts);
        let palette = view.palette;
        if view.layout.cards {
            self.cards();
            return self.thumb();
        }
        let now = recent::now();
        let visible = view.layout.visible(view.hits.len(), view.scroll);
        let compact = view.layout.compact;
        let chosen = |at: usize| {
            if view.marked.is_empty() { view.selected == Some(at) } else { view.marked.contains(&at) }
        };
        // First, as it may spill onto the row below.
        for at in visible.clone().filter(|&at| chosen(at)) {
            let row = view.layout.row(at, view.scroll);
            let row = if compact { Rect { y: row.y - 3.0, h: row.h + 4.0, ..row } } else { row };
            view.theme.selection(self.canvas, palette, row);
        }
        for index in visible {
            let row = view.layout.row(index, view.scroll);
            if !self.canvas.shows(row) {
                continue;
            }
            let hit = &view.hits[index];
            let selected = chosen(index);
            let hovered = !selected && view.hover == Target::Row(index);
            if hovered {
                let radius = if compact { 8.0 } else { 16.0 };
                self.canvas.fill(view.layout.highlight(row), self.round(radius), palette.hover, 1.0);
            }
            let (text, muted, marked) = if selected {
                (palette.on_selection, palette.on_selection, palette.on_selection_marked)
            } else {
                (palette.text, palette.muted, palette.accent)
            };
            // Halfway into what's under it.
            let under = if selected {
                palette.selection
            } else if hovered {
                palette.hover
            } else {
                palette.background
            };
            let faded = view.faded(index);
            let faint = |color: Color| if faded { blend(color, under, 0.5) } else { color };
            let (text, muted, marked) = (faint(text), faint(muted), faint(marked));

            let extension = hit.name.rsplit_once('.').filter(|_| !hit.is_dir).map(|(_, ext)| ext.to_lowercase());
            let kind = match &extension {
                _ if hit.is_dir => Category::Folders,
                Some(ext) => Category::of_extension(ext),
                None => Category::All,
            };
            let particular = extension.as_deref().and_then(theme::file_glyph);
            let changed = view.changed.and_then(|times| times.get(index).copied());
            let seed = hit.name.bytes().fold(0u32, |seed, byte| seed.wrapping_mul(31).wrapping_add(byte as u32));
            let tile = if compact {
                Rect::new(row.x + 12.0, row.y + 6.0, 26.0, 24.0)
            } else {
                Rect::new(row.x + 14.0, row.y + 8.0, 36.0, 30.0)
            };
            let color =
                faint(palette.selected_tile.filter(|_| selected).unwrap_or(view.flavor(kind, extension.as_deref())));
            view.theme.tile(self.canvas, tile, color, changed.map(|then| now.saturating_sub(then)), seed);
            let (glyph, ink) = view.theme.icon(palette, kind, color);
            let ink = faint(ink);
            // Drives and known folders on This PC have their own.
            let own = view.listing.as_ref().and_then(|listing| listing.icons.get(index).copied().flatten());
            let glyph = own.or(particular).unwrap_or(glyph);
            self.text(glyph, fonts.icon, tile, ink, Align::Center);

            let left = tile.x + tile.w + if compact { 10.0 } else { 12.0 };
            let columns = if row.w > 620.0 { view.layout.details() } else { 0.0 };
            let width = row.x + row.w - left - 14.0 - columns;
            if let Some(listing) = &view.listing {
                self.listed(listing, index, row, left, width, columns > 0.0, (text, muted));
                continue;
            }
            let name = format::safe(&hit.name);
            let marks = view.query.map(|q| highlights(&name, q)).unwrap_or_default();
            self.name(&name, Rect::new(left, row.y + 7.0, width, 22.0), &marks, text, marked);
            let folder = match view.inside {
                Some(inside) => within(&hit.folder, inside),
                None => format::safe(&hit.folder),
            };
            self.text(&folder, fonts.small, Rect::new(left, row.y + 26.0, width, 19.0), muted, Align::Path);

            if columns == 0.0 {
                continue;
            }
            let meta = view.meta.get(&hit.path()).copied().flatten();
            let size = meta.filter(|_| !hit.is_dir).map(|meta| format::size(meta.size)).unwrap_or_default();
            // Under their headings, centered on the row.
            let [_, (_, size_at), (_, date_at)] = view.layout.columns();
            let (size_at, date_at) = (Rect { y: row.y, h: row.h, ..size_at }, Rect { y: row.y, h: row.h, ..date_at });
            if let Some(then) = changed {
                let color = if selected { palette.on_selection } else { palette.accent };
                self.text(&size, fonts.small, size_at, text, Align::Right);
                self.text(&format::age(then, now), fonts.chip, date_at, color, Align::Right);
            } else if let Some(meta) = meta {
                self.text(&size, fonts.small, size_at, text, Align::Right);
                self.text(&format::date(meta.modified), fonts.small, date_at, muted, Align::Right);
            }
        }
        self.thumb();
    }

    fn thumb(&mut self) {
        let (view, palette) = (self.view, self.view.palette);
        if let Some(thumb) = view.layout.thumb(view.hits.len(), view.scroll) {
            let color = if view.hover == Target::Scrollbar { palette.scroll_hover } else { palette.muted };
            view.theme.thumb(self.canvas, thumb, color);
        }
    }

    /// A folder as cards: a big icon over each name.
    fn cards(&mut self) {
        let (view, fonts) = (self.view, self.fonts);
        let palette = view.palette;
        let Some(listing) = &view.listing else { return };
        for index in view.layout.visible(view.hits.len(), view.scroll) {
            let card = view.layout.row(index, view.scroll);
            if !self.canvas.shows(card) {
                continue;
            }
            let hit = &view.hits[index];
            let selected =
                if view.marked.is_empty() { view.selected == Some(index) } else { view.marked.contains(&index) };
            let (text, muted, under) = if selected {
                self.canvas.fill(card, self.round(8.0), palette.selection, 1.0);
                (palette.on_selection, palette.on_selection, palette.selection)
            } else if view.hover == Target::Row(index) {
                self.canvas.fill(card, self.round(8.0), palette.hover, 1.0);
                (palette.text, palette.muted, palette.hover)
            } else {
                (palette.text, palette.muted, palette.background)
            };
            let faded = view.faded(index);
            let faint = |color: Color| if faded { blend(color, under, 0.5) } else { color };
            let (text, muted) = (faint(text), faint(muted));

            let extension = hit.name.rsplit_once('.').filter(|_| !hit.is_dir).map(|(_, ext)| ext.to_lowercase());
            let kind = match &extension {
                _ if hit.is_dir => Category::Folders,
                Some(ext) => Category::of_extension(ext),
                None => Category::All,
            };
            let particular = extension.as_deref().and_then(theme::file_glyph);
            let seed = hit.name.bytes().fold(0u32, |seed, byte| seed.wrapping_mul(31).wrapping_add(byte as u32));
            let tile = Rect::new(card.x + (card.w - 64.0) / 2.0, card.y + 12.0, 64.0, 60.0);
            let color =
                faint(palette.selected_tile.filter(|_| selected).unwrap_or(view.flavor(kind, extension.as_deref())));
            view.theme.tile(self.canvas, tile, color, None, seed);
            let (glyph, ink) = view.theme.icon(palette, kind, color);
            let ink = faint(ink);
            let glyph = listing.icons.get(index).copied().flatten().or(particular).unwrap_or(glyph);
            self.text(glyph, fonts.big, tile, ink, Align::Center);

            let label = listing.labels.get(index).cloned().flatten();
            let name = format::safe(label.as_deref().unwrap_or(&hit.name));
            let words = Rect::new(card.x + 6.0, card.y + GRID_NAME_Y, card.w - 12.0, 20.0);
            match listing.notes.get(index).cloned().flatten() {
                // Drives say how full they are under their name.
                Some(note) => {
                    self.text(&name, fonts.body, words, text, Align::Center);
                    self.text(&note, fonts.small, Rect { y: words.y + 20.0, ..words }, muted, Align::Center);
                }
                None if view.renaming == Some(index) => {}
                None => self.two_lines(&name, words, text),
            }
        }
    }

    /// `text` centered in `first` and the line under it, broken between words where it can be.
    fn two_lines(&mut self, text: &str, first: Rect, color: Color) {
        let font = self.fonts.body;
        let wide: Vec<u16> = text.encode_utf16().collect();
        if !self.canvas.shows(Rect { h: first.h * 2.0, ..first }) {
            return;
        }
        if self.canvas.measure(&wide, font) <= first.w {
            self.canvas.text(&wide, font, first, color, Align::Center);
            return;
        }
        // The most that fits on the first line.
        let (mut fits, mut over) = (1, wide.len());
        while fits + 1 < over {
            let middle = (fits + over) / 2;
            if self.canvas.measure(&wide[..middle], font) <= first.w { fits = middle } else { over = middle }
        }
        let breaks = |c: u16| matches!(c, 0x20 | 0x2d | 0x5f | 0x2e);
        let split = wide[..fits].iter().rposition(|&c| breaks(c)).map(|at| at + 1).filter(|&at| at > fits / 2);
        let split = split.unwrap_or(fits);
        let (top, rest) = wide.split_at(split);
        let trim = |line: &[u16]| -> Vec<u16> {
            let start = line.iter().position(|&c| c != 0x20).unwrap_or(line.len());
            let end = line.iter().rposition(|&c| c != 0x20).map_or(start, |at| at + 1);
            line[start..end.max(start)].to_vec()
        };
        self.canvas.text(&trim(top), font, first, color, Align::Center);
        self.canvas.text(&trim(rest), font, Rect { y: first.y + first.h, ..first }, color, Align::Center);
    }

    /// The rest of a row in a folder: its name, then its size or what it holds, and its date.
    #[allow(clippy::too_many_arguments)]
    fn listed(
        &mut self,
        listing: &Listing,
        at: usize,
        row: Rect,
        left: f32,
        width: f32,
        details: bool,
        ink: (Color, Color),
    ) {
        let (view, fonts) = (self.view, self.fonts);
        let (text, muted) = ink;
        let hit = &view.hits[at];
        let label = listing.labels.get(at).cloned().flatten();
        let name = format::safe(label.as_deref().unwrap_or(&hit.name));
        let line = Rect::new(left, row.y, width, row.h);
        self.text(&name, fonts.body, line, text, Align::Left);
        if !details {
            return;
        }
        let [_, (_, size_at), (_, date_at)] = view.layout.columns();
        let (size_at, date_at) = (Rect { y: row.y, h: row.h, ..size_at }, Rect { y: row.y, h: row.h, ..date_at });
        if let Some(note) = listing.notes.get(at).cloned().flatten() {
            // Drives' space is longer than a size, and they have no date.
            let wide = Rect { x: size_at.x - 140.0, w: date_at.x + date_at.w - size_at.x + 140.0, ..size_at };
            self.text(&note, fonts.small, wide, muted, Align::Right);
            return;
        }
        let meta = listing.sizes.get(at).copied().flatten();
        let size = if hit.is_dir {
            match listing.counts.get(&hit.name) {
                Some(1) => "1 item".to_owned(),
                Some(&count) => format!("{} items", format::count(count)),
                None => String::new(),
            }
        } else {
            meta.map(|meta| format::size(meta.size)).unwrap_or_default()
        };
        self.text(&size, fonts.small, size_at, if hit.is_dir { muted } else { text }, Align::Right);
        if let Some(meta) = meta.filter(|meta| meta.modified != 0) {
            self.text(&format::date(meta.modified), fonts.small, date_at, muted, Align::Right);
        }
    }

    fn footer(&mut self) {
        let (view, font) = (self.view, self.fonts.small);
        let palette = view.palette;
        let (width, height) = (view.layout.width, view.layout.height);
        let top = height - FOOTER;
        // A little above, for whatever the theme puts along the top edge.
        if !self.canvas.shows(Rect::new(0.0, top - 4.0, width, FOOTER + 4.0)) {
            return;
        }
        view.theme.footer(self.canvas, palette, Rect::new(0.0, top, width, FOOTER));

        let (top, tall) = (top + 5.0, FOOTER - 8.0);
        let (dot, state) = match view.status {
            Status::Loading => (palette.busy, "Loading"),
            Status::Indexing => (palette.busy, "Indexing"),
            Status::CatchingUp => (palette.busy, "Checking for changes"),
            Status::Live => (palette.live, "Up to date"),
        };
        self.canvas.fill(Rect::new(MARGIN, top + tall / 2.0 - 4.0, 8.0, 8.0), 4.0, dot, 1.0);
        let left = format!("{state}  ·  {} items", format::count(view.items));
        let ink = palette.footer_text;
        self.text(&left, font, Rect::new(MARGIN + 15.0, top, 250.0, tall), ink, Align::Left);

        if width > 840.0 {
            let keys = if view.layout.settings {
                "Esc goes back"
            } else if view.listing.is_some() {
                "Enter open   Backspace up   F2 rename   Del delete"
            } else if view.layout.recent {
                "Ctrl+Alt+Space opens this anywhere"
            } else {
                "Enter open   Ctrl+Enter show in folder   Tab filter"
            };
            let middle = Rect::new(width / 2.0 - 150.0, top, 300.0, tall);
            self.text(keys, font, middle, ink, Align::Center);
        }
        let right = if let Some(notice) = view.notice {
            notice.to_owned()
        } else if view.layout.settings {
            return;
        } else if let Some(summary) = view.summary.clone().filter(|_| view.listing.is_some() || view.marked.len() > 1) {
            summary
        } else if view.layout.recent {
            if view.paused {
                "Paused while you browse".to_owned()
            } else {
                "Try *.pdf or ext:png or folder:projects".to_owned()
            }
        } else if let Some((done, of)) = view.sorting.filter(|_| view.has_text) {
            let what = if view.sort.by == Order::Size { "sizes" } else { "dates" };
            format!("Reading {what}: {} of {}", format::count(done), format::count(of))
        } else if view.query.is_some() && view.sort.by != Order::Best && view.total > SORT_LIMIT {
            let (best, total) = (format::count(SORT_LIMIT), format::count(view.total));
            format!("Sorted the best {best} of {total} in {:.0} ms", view.elapsed_ms.max(1.0))
        } else if view.query.is_some() {
            format!("{} matches in {:.0} ms", format::count(view.total), view.elapsed_ms.max(1.0))
        } else {
            return;
        };
        let room = if view.notice.is_some() { (width / 2.0 - MARGIN).max(236.0) } else { 236.0 };
        self.text(&right, font, Rect::new(width - MARGIN - room, top, room, tall), ink, Align::Right);
    }
}

/// Where the query words are within `name`, in order and not overlapping.
fn highlights(name: &str, query: &Query) -> Vec<Range<usize>> {
    let mut lower = name.to_lowercase();
    if lower.len() != name.len() {
        // Offsets would not line up, so only fold ASCII.
        lower = name.to_ascii_lowercase();
    }
    let mut found: Vec<Range<usize>> = query
        .highlights()
        .filter_map(|word| {
            let at = lower.find(word)?;
            name.get(at..at + word.len()).map(|_| at..at + word.len())
        })
        .collect();
    found.sort_by_key(|range| range.start);
    found.dedup_by(|next, kept| {
        let overlaps = next.start < kept.end;
        if overlaps {
            kept.end = kept.end.max(next.end);
        }
        overlaps
    });
    found
}

/// Where `folder` is within the folder being searched, as `Projects\app`, or `Here` if it's that one.
fn within(folder: &str, inside: &str) -> String {
    let base = inside.trim_end_matches('\\');
    let rest = folder.get(..base.len()).filter(|head| head.eq_ignore_ascii_case(base)).map(|_| &folder[base.len()..]);
    match rest.map(|rest| rest.trim_start_matches('\\')) {
        Some("") => "Here".to_owned(),
        Some(rest) => format::safe(rest),
        None => format::safe(folder),
    }
}

/// `a` moved `amount` of the way to `b`.
fn blend(a: Color, b: Color, amount: f32) -> Color {
    let channel = |shift: u32| {
        let (x, y) = (((a.0 >> shift) & 0xff) as f32, ((b.0 >> shift) & 0xff) as f32);
        ((x + (y - x) * amount).round() as u32) << shift
    };
    Color(channel(16) | channel(8) | channel(0))
}
