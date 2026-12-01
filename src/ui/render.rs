//! What the window looks like.

use std::collections::HashMap;
use std::ops::Range;

use everywhere::engine::Status;
use everywhere::query::{Category, Query};
use everywhere::search::Hit;
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;
use windows::core::{PCWSTR, Result, w};

use super::canvas::{Align, Canvas};
use super::format;
use super::layout::{EXAMPLES, FOOTER, Layout, MARGIN, Rect, Target};
use super::shell::Meta;
use super::theme::{Color, Theme};

pub struct View<'a> {
    pub layout: Layout,
    pub theme: Theme,
    pub category: Category,
    pub hover: Target,
    pub welcome: bool,
    pub has_text: bool,
    pub hits: &'a [Hit],
    pub query: Option<&'a Query>,
    pub total: usize,
    pub elapsed_ms: f32,
    pub selected: usize,
    pub scroll: f32,
    pub status: Status,
    pub items: usize,
    pub meta: &'a HashMap<String, Option<Meta>>,
}

struct Fonts {
    name: HFONT,
    marked: HFONT,
    body: HFONT,
    small: HFONT,
    chip: HFONT,
    title: HFONT,
    icon: HFONT,
    big_icon: HFONT,
}

impl Fonts {
    fn new(scale: f32) -> Self {
        let make = |family: PCWSTR, size: f32, weight: i32, quality: FONT_QUALITY| {
            // SAFETY: static family names; deleted in Drop.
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
                    family,
                )
            }
        };
        let (regular, semibold, icons) = (w!("Segoe UI"), w!("Segoe UI Semibold"), w!("Segoe Fluent Icons"));
        Self {
            name: make(semibold, 14.0, 600, CLEARTYPE_QUALITY),
            marked: make(regular, 14.0, 700, CLEARTYPE_QUALITY),
            body: make(regular, 14.0, 400, CLEARTYPE_QUALITY),
            small: make(regular, 12.0, 400, CLEARTYPE_QUALITY),
            chip: make(semibold, 12.5, 600, CLEARTYPE_QUALITY),
            title: make(semibold, 24.0, 600, CLEARTYPE_QUALITY),
            // Color fringes spoil icons.
            icon: make(icons, 17.0, 400, ANTIALIASED_QUALITY),
            big_icon: make(icons, 30.0, 400, ANTIALIASED_QUALITY),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        let fonts = [self.name, self.marked, self.body, self.small, self.chip, self.title, self.icon, self.big_icon];
        for font in fonts {
            // SAFETY: created in `new`, and no longer selected into any context.
            let _ = unsafe { DeleteObject(font.into()) };
        }
    }
}

pub struct Renderer {
    canvas: Canvas,
    fonts: Fonts,
}

impl Renderer {
    pub fn new(window: HWND, scale: f32) -> Result<Self> {
        let canvas = Canvas::new(client(window)?.right.max(1), scale)?;
        Ok(Self { canvas, fonts: Fonts::new(scale) })
    }

    pub fn paint(&mut self, window: HWND, dc: HDC, dirty: RECT, scale: f32, view: &View) -> Result<()> {
        let width = client(window)?.right.max(1);
        if !self.canvas.fits(width, scale) {
            *self = Self::new(window, scale)?;
        }
        let fonts = &self.fonts;
        self.canvas.paint(dc, dirty, view.theme.background, |canvas| Painter { canvas, fonts, view }.draw());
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
    view: &'a View<'a>,
}

impl Painter<'_> {
    fn draw(&mut self) {
        self.header();
        if self.view.welcome {
            self.welcome();
        } else if self.view.hits.is_empty() {
            self.no_matches();
        } else {
            let list = self.view.layout.list();
            let (fonts, view) = (self.fonts, self.view);
            self.canvas.clipped(list, |canvas| Painter { canvas, fonts, view }.results());
        }
        self.footer();
    }

    fn text(&mut self, text: &str, font: HFONT, r: Rect, color: Color, align: Align) {
        if self.canvas.shows(r) {
            let text: Vec<u16> = text.encode_utf16().collect();
            self.canvas.text(&text, font, r, color, align);
        }
    }

    /// A name with the matched parts in the accent color.
    fn name(&mut self, text: &str, r: Rect, marks: &[Range<usize>]) {
        let theme = &self.view.theme;
        let right = r.x + r.w;
        let mut x = r.x;
        let mut at = 0;
        for piece in marks.iter().cloned().chain(std::iter::once(text.len()..text.len())) {
            let styles =
                [(at..piece.start, self.fonts.name, theme.text), (piece.clone(), self.fonts.marked, theme.accent)];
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
        let theme = &view.theme;
        let field = view.layout.search();
        self.canvas.fill(field, 12.0, theme.field, 1.0);
        self.canvas.outline(field, 12.0, if view.has_text { theme.accent } else { theme.border });
        let icon = Rect::new(field.x + 10.0, field.y, 34.0, field.h);
        self.text("\u{e721}", self.fonts.icon, icon, theme.accent, Align::Center);

        if view.has_text {
            let clear = view.layout.clear();
            if view.hover == Target::Clear {
                self.canvas.fill(clear, 8.0, theme.hover, 1.0);
            }
            self.text("\u{e711}", self.fonts.icon, clear, theme.muted, Align::Center);
        }

        for (category, chip) in view.layout.chips() {
            let color = if category == view.category {
                self.canvas.fill(chip, 15.0, theme.accent, 1.0);
                theme.on_accent
            } else {
                if view.hover == Target::Chip(category) {
                    self.canvas.fill(chip, 15.0, theme.selected, 1.0);
                }
                self.canvas.outline(chip, 15.0, theme.border);
                theme.muted
            };
            self.text(category.label(), self.fonts.chip, chip, color, Align::Center);
        }
    }

    fn welcome(&mut self) {
        let (view, fonts) = (self.view, self.fonts);
        let theme = &view.theme;
        let (width, first) = (view.layout.width, view.layout.examples().next().map_or(0.0, |(_, r)| r.y));
        let badge = Rect::new(width / 2.0 - 32.0, first - 164.0, 64.0, 64.0);
        if badge.y >= view.layout.list().y {
            self.canvas.fill(badge, 20.0, theme.accent, 0.14);
            self.text("\u{e721}", fonts.big_icon, badge, theme.accent, Align::Center);
        }
        let title = Rect::new(0.0, first - 88.0, width, 36.0);
        self.text("Find anything, instantly", fonts.title, title, theme.text, Align::Center);
        let subtitle = match view.status {
            Status::Loading => "Loading your index…".to_owned(),
            Status::Indexing => format!(
                "Indexing your drives for the first time… {} so far. You can search already.",
                format::count(view.items)
            ),
            _ => format!("{} files and folders, ready to search", format::count(view.items)),
        };
        self.text(&subtitle, fonts.body, Rect::new(0.0, first - 52.0, width, 26.0), theme.muted, Align::Center);

        for (i, card) in view.layout.examples() {
            if card.y + card.h > view.layout.height - FOOTER {
                break;
            }
            let (example, caption) = EXAMPLES[i];
            let background = if view.hover == Target::Example(i) { theme.selected } else { theme.field };
            self.canvas.fill(card, 10.0, background, 1.0);
            self.canvas.outline(card, 10.0, theme.border);
            let line = |y: f32, h: f32| Rect::new(card.x + 14.0, card.y + y, card.w - 28.0, h);
            self.text(example, fonts.name, line(6.0, 22.0), theme.accent, Align::Left);
            self.text(caption, fonts.small, line(27.0, 19.0), theme.muted, Align::Left);
        }
    }

    fn no_matches(&mut self) {
        let (view, fonts) = (self.view, self.fonts);
        // No query means the first results have not arrived yet.
        if view.query.is_none() {
            return;
        }
        let list = view.layout.list();
        let middle = list.y + list.h / 2.0;
        let title = Rect::new(list.x, middle - 34.0, list.w, 36.0);
        self.text("No matches", fonts.title, title, view.theme.text, Align::Center);
        let hint = match (view.status, view.category) {
            (Status::Indexing, _) => "Still indexing, so it may turn up in a moment",
            (_, Category::All) => "Try fewer words or a wildcard",
            _ => "Try the All filter or fewer words",
        };
        let line = Rect::new(list.x, middle + 4.0, list.w, 24.0);
        self.text(hint, fonts.body, line, view.theme.muted, Align::Center);
    }

    fn results(&mut self) {
        let (view, fonts) = (self.view, self.fonts);
        let theme = &view.theme;
        for index in view.layout.visible(view.hits.len(), view.scroll) {
            let row = view.layout.row(index, view.scroll);
            if !self.canvas.shows(row) {
                continue;
            }
            let hit = &view.hits[index];
            let background = Rect::new(row.x, row.y + 2.0, row.w, row.h - 4.0);
            if index == view.selected {
                self.canvas.fill(background, 10.0, theme.selected, 1.0);
                self.canvas.fill(Rect::new(row.x, row.y + 18.0, 3.0, row.h - 36.0), 1.5, theme.accent, 1.0);
            } else if view.hover == Target::Row(index) {
                self.canvas.fill(background, 10.0, theme.hover, 1.0);
            }

            let (glyph, tint) = theme.kind(if hit.is_dir {
                Category::Folders
            } else {
                hit.name.rsplit_once('.').map_or(Category::All, |(_, ext)| Category::of_extension(&ext.to_lowercase()))
            });
            let tile = Rect::new(row.x + 14.0, row.y + 10.0, 36.0, 36.0);
            self.canvas.fill(tile, 9.0, tint, 0.14);
            self.text(glyph, fonts.icon, tile, tint, Align::Center);

            let left = tile.x + tile.w + 12.0;
            let columns = if row.w > 620.0 { 116.0 } else { 0.0 };
            let width = row.x + row.w - left - 14.0 - columns;
            let name = format::safe(&hit.name);
            let marks = view.query.map(|q| highlights(&name, q)).unwrap_or_default();
            self.name(&name, Rect::new(left, row.y + 8.0, width, 22.0), &marks);
            let folder = format::safe(&hit.folder);
            self.text(&folder, fonts.small, Rect::new(left, row.y + 29.0, width, 19.0), theme.muted, Align::Path);

            if columns > 0.0
                && let Some(Some(meta)) = view.meta.get(&hit.path())
            {
                let x = row.x + row.w - 14.0 - 104.0;
                if !hit.is_dir {
                    let size = format::size(meta.size);
                    self.text(&size, fonts.small, Rect::new(x, row.y + 9.0, 104.0, 20.0), theme.text, Align::Right);
                }
                let date = format::date(meta.modified);
                self.text(&date, fonts.small, Rect::new(x, row.y + 29.0, 104.0, 19.0), theme.muted, Align::Right);
            }
        }
        if let Some(thumb) = view.layout.thumb(view.hits.len(), view.scroll) {
            let alpha = if view.hover == Target::Scrollbar { 0.9 } else { 0.45 };
            self.canvas.fill(thumb, 2.0, theme.muted, alpha);
        }
    }

    fn footer(&mut self) {
        let (view, font) = (self.view, self.fonts.small);
        let theme = &view.theme;
        let (width, top) = (view.layout.width, view.layout.height - FOOTER);
        self.canvas.fill(Rect::new(0.0, top, width, 1.0), 0.0, theme.border, 1.0);

        let (dot, state) = match view.status {
            Status::Loading => (theme.busy, "Loading"),
            Status::Indexing => (theme.busy, "Indexing"),
            Status::CatchingUp => (theme.busy, "Checking for changes"),
            Status::Live => (theme.live, "Up to date"),
        };
        self.canvas.fill(Rect::new(MARGIN, top + 13.0, 8.0, 8.0), 4.0, dot, 1.0);
        let left = format!("{state}  ·  {} items", format::count(view.items));
        self.text(&left, font, Rect::new(MARGIN + 15.0, top, 280.0, FOOTER), theme.muted, Align::Left);

        let right_side = |w: f32| Rect::new(width - MARGIN - w, top, w, FOOTER);
        if view.welcome {
            let keys = "Ctrl+Alt+Space to open from anywhere";
            self.text(keys, font, right_side(300.0), theme.muted, Align::Right);
            return;
        }
        if width > 820.0 {
            let keys = "Enter open   Ctrl+Enter show in folder   Tab filter";
            let middle = Rect::new(width / 2.0 - 170.0, top, 340.0, FOOTER);
            self.text(keys, font, middle, theme.muted, Align::Center);
        }
        if view.query.is_some() {
            let right = format!("{} matches in {:.0} ms", format::count(view.total), view.elapsed_ms.max(1.0));
            self.text(&right, font, right_side(240.0), theme.muted, Align::Right);
        }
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
