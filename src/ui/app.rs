//! Window state and what each interaction does.
//!
//! Many Win32 calls re-enter the window procedure, so state lives in individual cells and no borrow
//! is held across such a call.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use everywhere::engine::{Engine, Event, Status, release_memory};
use everywhere::query::{Category, Query};
use everywhere::recent;
use everywhere::scan::wide;
use everywhere::search::Hit;
use everywhere::sort::{Order, Sort};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::HDROP;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR};

use super::browse::{self, Entry, History, Listed, Lister, Place, Side, Visit};
use super::files::{self, Op, Picked};
use super::format;
use super::frames::Frames;
use super::layout::{FOOTER, Layout, Target};
use super::popup::{self, Entry as Line, Item};
use super::render::{Listing, Renderer, View};
use super::shell::{self, Meta, MetaLoader, OpenAs};
use super::theme::{self, Palette, THEMES, Theme};
use super::verbs;
use super::{WM_FILES_DONE, WM_FRAME, WM_SIDEBAR, WM_UPDATE, pressed, settings, tray, updater};

pub const TIMER_REFRESH: usize = 2;
pub const TIMER_PROGRESS: usize = 3;
pub const TIMER_WOBBLE: usize = 4;
pub const TIMER_AGES: usize = 5;
pub const TIMER_UPDATES: usize = 6;
pub const TIMER_SORTING: usize = 7;
pub const TIMER_RELIST: usize = 8;
pub const TIMER_NOTICE: usize = 9;
pub const TIMER_CHIPS: usize = 10;

const MENU_REVEAL: usize = 2;
const MENU_COPY_PATH: usize = 3;
const MENU_SHOW: usize = 5;
const MENU_EXIT: usize = 6;
const MENU_SETTINGS: usize = 7;
const MENU_UPDATE: usize = 8;
const MENU_AUTO_UPDATE: usize = 9;
const MENU_EXPLORER: usize = 10;
const MENU_TERMINAL: usize = 11;
const MENU_PASTE: usize = 12;
const MENU_NEW_FOLDER: usize = 13;
const MENU_REFRESH: usize = 14;
const MENU_HIDDEN: usize = 15;
const MENU_PROPERTIES: usize = 16;
const MENU_OPEN: usize = 17;
const MENU_CUT: usize = 18;
const MENU_COPY: usize = 19;
const MENU_RENAME: usize = 20;
const MENU_DELETE: usize = 21;
const MENU_MORE: usize = 22;
const MENU_CHOOSE_APP: usize = 23;
/// The apps to open with, then apps' own commands, from these up.
const MENU_APPS: usize = 100;
const MENU_VERBS: usize = 200;

/// Icons in the menus, from Segoe Fluent Icons.
mod glyph {
    pub const OPEN: &str = "\u{e8e5}";
    pub const OPEN_WITH: &str = "\u{e7ac}";
    pub const CUT: &str = "\u{e8c6}";
    pub const COPY: &str = "\u{e8c8}";
    pub const PASTE: &str = "\u{e77f}";
    pub const RENAME: &str = "\u{e8ac}";
    pub const DELETE: &str = "\u{e74d}";
    pub const PATH: &str = "\u{e71b}";
    pub const FOLDER: &str = "\u{e8da}";
    pub const EXPLORER: &str = "\u{ec50}";
    pub const TERMINAL: &str = "\u{e756}";
    pub const PROPERTIES: &str = "\u{e946}";
    pub const MORE: &str = "\u{e712}";
    pub const NEW_FOLDER: &str = "\u{e8f4}";
    pub const REFRESH: &str = "\u{e72c}";
}
/// How long a note like "Copied 3 items" stays in the footer.
const NOTICE_FOR: u32 = 3000;
/// Changes on disk often come in bursts, as when a file is being written.
const RELIST_AFTER: u32 = 150;
/// How quickly scrolling eases to where it's going: the distance left shrinks by e every this long.
const SCROLL_EASE: f32 = 0.03;
/// How much of the way the filters open or close each frame, for about a tenth of a second.
const CHIPS_STEP: f32 = 0.2;
const META_CACHE: usize = 512;
/// How much of the wobble each frame uses up, for about half a second in all.
const WOBBLE_STEP: f32 = 0.032;
/// A pointer left resting on the list shouldn't freeze it for good.
const POINTING: Duration = Duration::from_secs(3);
/// The first check waits for sign-in to settle, then they're daily.
const FIRST_UPDATE_CHECK: u32 = 60_000;
const UPDATE_CHECKS: u32 = 24 * 60 * 60 * 1000;

/// From the threads that check for and install updates.
enum News {
    Available { version: String, asked: bool },
    UpToDate,
    Failed(String),
}

#[derive(Default)]
struct Results {
    hits: Vec<Hit>,
    /// When each changed, if these are recent changes.
    changed: Option<Vec<u64>>,
    query: Option<Query>,
    total: usize,
    elapsed_ms: f32,
    /// What a folder holds, rather than matches.
    listing: bool,
    /// For each hit in a folder, its size and date, a name to show instead and a note for the size.
    sizes: Vec<Option<Meta>>,
    labels: Vec<Option<String>>,
    notes: Vec<Option<String>>,
    icons: Vec<Option<&'static str>>,
}

/// What the list is showing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Nothing typed, everywhere.
    Recent,
    Search,
    /// Nothing typed, in a folder or on This PC.
    Listing,
}

/// How far reading the folder being shown has got.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Reading {
    Loading,
    Read,
    Failed(String),
}

pub struct App {
    pub window: HWND,
    pub edit: HWND,
    engine: Arc<Engine>,
    loader: MetaLoader,
    renderer: RefCell<Option<Renderer>>,
    theme: Cell<&'static dyn Theme>,
    /// Following Windows.
    dark: Cell<bool>,
    /// Behind the search text.
    field_brush: Cell<HBRUSH>,
    font: Cell<HFONT>,
    category: Cell<Category>,
    sort: Cell<Sort>,
    results: RefCell<Results>,
    meta: RefCell<HashMap<String, Option<Meta>>>,
    generation: Cell<u64>,
    /// The text changed and its results aren't here yet, so Enter must not act on the old ones.
    stale: Cell<bool>,
    selected: Cell<usize>,
    scroll: Cell<f32>,
    scroll_to: Cell<f32>,
    /// When the last frame of scrolling was drawn, while it is moving.
    scrolled: Cell<Option<Instant>>,
    frames: Frames,
    hover: Cell<Target>,
    dragging: Cell<bool>,
    items: Cell<usize>,
    progress_ticks: Cell<u32>,
    refresh_due: Cell<bool>,
    /// Recent changes start with nothing selected, so Enter can't open whatever just landed on top.
    picked: Cell<bool>,
    /// What the first click of a double click was on.
    pressed: RefCell<Option<String>>,
    noise: Cell<bool>,
    /// When the pointer last really moved, and to where.
    pointed: Cell<Option<(Instant, i32, i32)>>,
    /// From 1 just after typing, down to 0.
    wobble: Cell<f32>,
    /// Showing the settings page instead of a list.
    settings: Cell<bool>,
    /// Checking for updates daily.
    auto_update: Cell<bool>,
    /// A newer release, once one is found.
    update: RefCell<Option<String>>,
    updating: Cell<bool>,
    /// Whether clicking the last notification installs the update.
    offering: Cell<bool>,
    news: Receiver<News>,
    tell: Sender<News>,
    /// The box that renames a file in place.
    renamer: HWND,
    /// The path being renamed, while the box is showing.
    renaming: RefCell<Option<String>>,
    lister: Lister,
    place: RefCell<Place>,
    history: RefCell<History>,
    /// Everything in the folder being shown, before the filters and the hidden switch.
    entries: RefCell<Vec<Entry>>,
    reading: RefCell<Reading>,
    /// The latest listing asked for; older ones are ignored.
    listed: Cell<u64>,
    /// How many entries each subfolder holds, by name.
    counts: RefCell<HashMap<String, usize>>,
    /// Rows picked with Ctrl or Shift. When empty, the selection is just `selected`.
    marked: RefCell<BTreeSet<usize>>,
    /// Where a Shift selection grows from.
    anchor: Cell<usize>,
    /// Showing hidden and system files.
    hidden: Cell<bool>,
    /// Icons in their kind's color.
    colored: Cell<bool>,
    /// Hidden files and app noise drawn faint.
    fade: Cell<bool>,
    /// Folders show as cards rather than a list.
    cards: Cell<bool>,
    /// A path to select once it shows up, after going up, pasting or making a folder.
    select_after: RefCell<Option<String>>,
    /// Starts renaming `select_after` once it shows up.
    rename_after: Cell<bool>,
    rename_font: Cell<HFONT>,
    /// Said in the footer for a moment.
    notice: RefCell<Option<String>>,
    /// The places down the left.
    sides: RefCell<Vec<Side>>,
    /// Drives and known folders, read on another thread for the sidebar.
    computer: Arc<Mutex<Option<Vec<Entry>>>>,
    /// How far the filters are showing: they open while something is typed.
    chips: Cell<f32>,
}

impl App {
    pub fn new(
        window: HWND,
        edit: HWND,
        renamer: HWND,
        engine: Arc<Engine>,
        loader: MetaLoader,
        lister: Lister,
    ) -> Self {
        let (theme, dark) = (theme::load(&super::data_dir()), theme::system_is_dark());
        let palette = theme.palette(dark);
        theme::apply_to_frame(palette, window);
        let (tell, news) = channel();
        Self {
            window,
            edit,
            engine,
            loader,
            renderer: RefCell::new(None),
            theme: Cell::new(theme),
            dark: Cell::new(dark),
            // SAFETY: replaced and freed in `restyle`.
            field_brush: Cell::new(unsafe { CreateSolidBrush(palette.field.gdi()) }),
            font: Cell::new(HFONT::default()),
            category: Cell::new(Category::All),
            sort: Cell::new(
                settings::get(&super::data_dir(), "sort").and_then(|id| Sort::parse(&id)).unwrap_or_default(),
            ),
            results: RefCell::default(),
            meta: RefCell::default(),
            generation: Cell::new(0),
            stale: Cell::new(false),
            selected: Cell::new(0),
            scroll: Cell::new(0.0),
            scroll_to: Cell::new(0.0),
            scrolled: Cell::new(None),
            frames: Frames::new({
                let post = super::poster(window);
                move || post(WM_FRAME)
            }),
            hover: Cell::new(Target::None),
            dragging: Cell::new(false),
            items: Cell::new(0),
            progress_ticks: Cell::new(0),
            refresh_due: Cell::new(false),
            picked: Cell::new(false),
            pressed: RefCell::default(),
            noise: Cell::new(false),
            pointed: Cell::new(None),
            wobble: Cell::new(0.0),
            settings: Cell::new(false),
            auto_update: Cell::new(settings::get(&super::data_dir(), "updates").as_deref() != Some("off")),
            update: RefCell::new(None),
            updating: Cell::new(false),
            offering: Cell::new(false),
            news,
            tell,
            renamer,
            renaming: RefCell::new(None),
            lister,
            place: RefCell::new(Place::Everywhere),
            history: RefCell::default(),
            entries: RefCell::default(),
            reading: RefCell::new(Reading::Read),
            listed: Cell::new(0),
            counts: RefCell::default(),
            marked: RefCell::default(),
            anchor: Cell::new(0),
            cards: Cell::new(settings::get(&super::data_dir(), "view").as_deref() == Some("cards")),
            colored: Cell::new(settings::get(&super::data_dir(), "icons").as_deref() != Some("plain")),
            fade: Cell::new(settings::get(&super::data_dir(), "fade").as_deref() != Some("off")),
            hidden: Cell::new(match settings::get(&super::data_dir(), "hidden").as_deref() {
                Some(saved) => saved == "on",
                None => browse::explorer_shows_hidden(),
            }),
            select_after: RefCell::new(None),
            rename_after: Cell::new(false),
            rename_font: Cell::new(HFONT::default()),
            notice: RefCell::new(None),
            sides: RefCell::new(browse::sidebar(&[])),
            computer: Arc::default(),
            chips: Cell::new(0.0),
        }
    }

    /// Reads the drives and known folders for the sidebar, as a network drive can take a while.
    pub fn read_sidebar(&self) {
        let (found, post) = (self.computer.clone(), super::poster(self.window));
        std::thread::spawn(move || {
            *found.lock().unwrap() = Some(browse::read_computer());
            post(WM_SIDEBAR);
        });
    }

    pub fn sidebar_read(&self) {
        if let Some(computer) = self.computer.lock().unwrap().take() {
            *self.sides.borrow_mut() = browse::sidebar(&computer);
            self.invalidate();
        }
    }

    /// Whether Windows wants things to move.
    fn animates(&self) -> bool {
        let mut animated = BOOL(0);
        // SAFETY: the out-pointer is a BOOL, as this query takes.
        let asked = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some((&raw mut animated).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        asked.is_ok() && animated.as_bool() && self.visible()
    }

    /// The filters show while something is typed, as they only narrow a search. They slide open.
    fn update_chips(&self) {
        let wanted = if self.mode() == Mode::Search { 1.0 } else { 0.0 };
        if self.chips.get() == wanted {
            return;
        }
        if self.animates() {
            self.timer(TIMER_CHIPS, 16);
        } else {
            self.chips.set(wanted);
            self.invalidate();
        }
    }

    fn scale(&self) -> f32 {
        // SAFETY: plain query.
        unsafe { GetDpiForWindow(self.window) }.max(96) as f32 / 96.0
    }

    fn layout(&self) -> Layout {
        let mut client = RECT::default();
        // SAFETY: valid out-pointer.
        let _ = unsafe { GetClientRect(self.window, &mut client) };
        let scale = self.scale();
        let (width, height) = (client.right as f32 / scale, client.bottom as f32 / scale);
        let settings = self.settings.get();
        let shape = self.theme.get().shape();
        let (recent, compact) = (self.recent() && !settings, self.listing() && !settings);
        let category = self.category.get();
        let filter = (category != Category::All).then_some(category);
        let cards = compact && self.cards.get();
        Layout { width, height, recent, settings, shape, compact, cards, chips: self.chips.get(), filter }
    }

    fn palette(&self) -> &'static Palette {
        self.theme.get().palette(self.dark.get())
    }

    fn text(&self) -> String {
        // SAFETY: the buffer has room for the text and its terminator.
        unsafe {
            let mut buf = vec![0u16; GetWindowTextLengthW(self.edit) as usize + 1];
            let len = GetWindowTextW(self.edit, &mut buf) as usize;
            String::from_utf16_lossy(&buf[..len])
        }
    }

    fn set_text(&self, text: &str) {
        let wide = wide(text);
        let end = wide.len() - 1;
        // SAFETY: `wide` is NUL-terminated.
        unsafe {
            let _ = SetWindowTextW(self.edit, PCWSTR(wide.as_ptr()));
            SendMessageW(self.edit, EM_SETSEL, Some(WPARAM(end)), Some(LPARAM(end as isize)));
            let _ = SetFocus(Some(self.edit));
        }
    }

    fn mode(&self) -> Mode {
        if !self.text().trim().is_empty() {
            Mode::Search
        } else if *self.place.borrow() == Place::Everywhere {
            Mode::Recent
        } else {
            Mode::Listing
        }
    }

    /// With no text and no folder, the list is of recent changes.
    fn recent(&self) -> bool {
        self.mode() == Mode::Recent
    }

    /// With no text in a folder, the list is what it holds.
    fn listing(&self) -> bool {
        self.mode() == Mode::Listing
    }

    /// Recent changes and folders start with nothing selected, so Enter can't open whatever is on top.
    fn selection(&self) -> Option<usize> {
        (self.picked.get() || self.mode() == Mode::Search).then_some(self.selected.get())
    }

    /// Recent changes hold still while they are being pointed at or scrolled through.
    fn held(&self) -> bool {
        let over = matches!(self.hover.get(), Target::Row(_) | Target::Scrollbar);
        let moving = self.pointed.get().is_some_and(|(when, ..)| when.elapsed() < POINTING);
        let pointing = self.dragging.get() || (over && moving);
        self.recent() && (pointing || self.scroll.get() > 0.0)
    }

    fn start_wobble(&self) {
        let wobbles = self.theme.get().shape().wobbles;
        if wobbles && self.animates() && self.wobble.get() == 0.0 {
            self.wobble.set(1.0);
            self.timer(TIMER_WOBBLE, 16);
        }
    }

    pub fn invalidate(&self) {
        // SAFETY: plain request.
        let _ = unsafe { InvalidateRect(Some(self.window), None, false) };
    }

    fn invalidate_rows(&self, rows: Range<f32>) {
        let scale = self.scale();
        let mut area = RECT::default();
        // SAFETY: both calls get valid rectangles.
        unsafe {
            let _ = GetClientRect(self.window, &mut area);
            area.top = (rows.start * scale) as i32;
            area.bottom = area.bottom.min((rows.end * scale).ceil() as i32);
            let _ = InvalidateRect(Some(self.window), Some(&area), false);
        }
    }

    fn visible(&self) -> bool {
        // SAFETY: plain queries.
        unsafe { IsWindowVisible(self.window).as_bool() && !IsIconic(self.window).as_bool() }
    }

    fn timer(&self, id: usize, milliseconds: u32) {
        // SAFETY: timers are tied to our window.
        unsafe { SetTimer(Some(self.window), id, milliseconds, None) };
    }

    fn stop_timer(&self, id: usize) {
        // SAFETY: killing a timer that isn't running is harmless.
        let _ = unsafe { KillTimer(Some(self.window), id) };
    }

    pub fn resized(&self) {
        let layout = self.layout();
        let scale = self.scale();
        let r = layout.edit();
        let px = |v: f32| (v * scale).round() as i32;
        let shape = self.theme.get().shape();
        let (family, weight) =
            if shape.search_bold { (shape.fonts.heavy, shape.fonts.heavy_weight) } else { (shape.fonts.regular, 400) };
        let family = wide(family);
        // SAFETY: the old font is freed once the control has the new one.
        unsafe {
            let font = CreateFontW(
                -px(shape.search_text),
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
                CLEARTYPE_QUALITY,
                0,
                PCWSTR(family.as_ptr()),
            );
            SendMessageW(self.edit, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            let old = self.font.replace(font);
            let _ = DeleteObject(old.into());
            let old = self.rename_font.replace(HFONT::default());
            if !old.is_invalid() {
                let _ = DeleteObject(old.into());
            }
            let _ = SetWindowPos(self.edit, None, px(r.x), px(r.y), px(r.w), px(r.h), SWP_NOZORDER | SWP_NOACTIVATE);
        }
        self.finish_rename(false, true);
        let max = layout.max_scroll(self.results.borrow().hits.len());
        self.scroll.set(self.scroll.get().min(max));
        self.scroll_to.set(self.scroll_to.get().min(max));
        self.invalidate();
    }

    /// Windows switched between light and dark.
    pub fn system_theme_changed(&self) {
        let dark = theme::system_is_dark();
        if dark != self.dark.get() {
            self.dark.set(dark);
            self.restyle();
        }
    }

    pub fn set_theme(&self, theme: &'static dyn Theme) {
        if theme.id() == self.theme.get().id() {
            return;
        }
        self.theme.set(theme);
        // Still used for now if it can't be saved.
        let _ = theme::save(&super::data_dir(), theme);
        self.wobble.set(0.0);
        self.stop_timer(TIMER_WOBBLE);
        self.restyle();
    }

    fn restyle(&self) {
        let palette = self.palette();
        theme::apply_to_frame(palette, self.window);
        // SAFETY: the edit control asks for the brush again when repainted, so the old one is unused.
        unsafe {
            let old = self.field_brush.replace(CreateSolidBrush(palette.field.gdi()));
            let _ = DeleteObject(old.into());
            let _ = InvalidateRect(Some(self.edit), None, true);
        }
        // Sizes differ between themes.
        self.resized();
    }

    pub fn edit_colors(&self, dc: HDC) -> LRESULT {
        let palette = self.palette();
        // SAFETY: `dc` comes from WM_CTLCOLOREDIT.
        unsafe {
            SetTextColor(dc, palette.on_field.gdi());
            SetBkColor(dc, palette.field.gdi());
        }
        LRESULT(self.field_brush.get().0 as isize)
    }

    pub fn paint(&self, dc: HDC, dirty: RECT) {
        let layout = self.layout();
        if let Some(count) = self.engine.count() {
            self.items.set(count);
        }
        let mut renderer = self.renderer.borrow_mut();
        if renderer.is_none() {
            *renderer = Renderer::new(self.window, self.scale(), self.theme.get()).ok();
        }
        let Some(active) = renderer.as_mut() else { return };

        let text = self.text();
        let results = self.results.borrow();
        let meta = self.meta.borrow();
        let marked = self.marked.borrow();
        let counts = self.counts.borrow();
        let reading = self.reading.borrow();
        let notice = self.notice.borrow();
        let place = self.place.borrow();
        let crumbs: Vec<String> = place.crumbs().into_iter().map(|(name, _)| name).collect();
        let sides = self.sides.borrow();
        let history = self.history.borrow();
        let listing = results.listing.then(|| Listing {
            sizes: &results.sizes,
            labels: &results.labels,
            icons: &results.icons,
            notes: &results.notes,
            counts: &counts,
            loading: *reading == Reading::Loading,
            failed: match &*reading {
                Reading::Failed(why) => Some(why.as_str()),
                _ => None,
            },
        });
        let view = View {
            layout,
            theme: self.theme.get(),
            palette: self.palette(),
            dark: self.dark.get(),
            category: self.category.get(),
            sort: self.sort.get(),
            hover: self.hover.get(),
            changed: results.changed.as_deref(),
            noise: self.noise.get(),
            paused: self.refresh_due.get() && self.held(),
            wobble: self.wobble.get(),
            gathering: !self.engine.has_gathered_recent(),
            has_text: !text.is_empty(),
            hits: &results.hits,
            query: results.query.as_ref(),
            total: results.total,
            elapsed_ms: results.elapsed_ms,
            selected: self.selection(),
            marked: &marked,
            scroll: self.scroll.get(),
            status: self.engine.status(),
            sorting: self.engine.sorting(),
            items: self.items.get(),
            meta: &meta,
            crumbs: &crumbs,
            sides: &sides,
            side_at: browse::side_for(&sides, &place),
            can_go: (history.can_go_back(), history.can_go_forward(), place.up().is_some()),
            listing,
            inside: place.folder().filter(|_| !text.trim().is_empty()),
            notice: notice.as_deref(),
            summary: self.summary(&results, &marked),
            renaming: self.renaming.borrow().is_some().then(|| self.selected.get()),
            colored: self.colored.get(),
            fade: self.fade.get(),
        };
        if active.paint(self.window, dc, dirty, self.scale(), &view).is_err() {
            // Rebuilt on the next paint.
            *renderer = None;
            return;
        }
        // Recent changes and folders arrive with theirs.
        if !layout.recent && !results.listing {
            let missing: Vec<String> = layout
                .visible(results.hits.len(), self.scroll.get())
                .map(|i| results.hits[i].path())
                .filter(|path| !meta.contains_key(path))
                .collect();
            if !missing.is_empty() {
                self.loader.request(missing);
            }
        }
    }

    /// How many there are and how many are picked, for the footer.
    fn summary(&self, results: &Results, marked: &BTreeSet<usize>) -> Option<String> {
        let picked = (marked.len() > 1).then(|| {
            let files = marked.iter().filter(|&&at| results.hits.get(at).is_some_and(|hit| !hit.is_dir));
            let bytes: u64 = files.filter_map(|&at| results.sizes.get(at).copied().flatten()).map(|m| m.size).sum();
            let size = if results.listing && bytes > 0 { format!(", {}", format::size(bytes)) } else { String::new() };
            format!("{} selected{size}", format::count(marked.len()))
        });
        if !results.listing {
            return picked;
        }
        let all = items(results.hits.len());
        Some(picked.map_or_else(|| all.clone(), |picked| format!("{all}  ·  {picked}")))
    }

    pub fn meta_loaded(&self) {
        {
            let mut meta = self.meta.borrow_mut();
            if meta.len() > META_CACHE {
                meta.clear();
            }
            meta.extend(self.loader.take());
        }
        self.invalidate();
    }

    pub fn query_changed(&self) {
        // Typing or picking a filter goes back to the list.
        self.settings.set(false);
        self.finish_rename(false, true);
        self.meta.borrow_mut().clear();
        self.scroll.set(0.0);
        self.scroll_to.set(0.0);
        self.selected.set(0);
        self.picked.set(false);
        self.marked.borrow_mut().clear();
        self.update_chips();
        if self.listing() {
            self.stale.set(false);
            self.show_listing(false);
            // It may have changed while searching.
            self.relist();
            self.invalidate();
            return;
        }
        self.stale.set(true);
        // Recent changes, folders and matches never stand in for each other.
        let swapped = {
            let results = self.results.borrow();
            results.changed.is_some() || results.listing
        };
        if self.recent() || swapped {
            *self.results.borrow_mut() = Results::default();
        }
        self.start_wobble();
        self.search();
        self.invalidate();
    }

    fn search(&self) {
        let (text, category) = (self.text(), self.category.get());
        let sort = self.sort.get();
        if sort.reads_disk() && !text.trim().is_empty() {
            // Says how far it has got, until its results arrive.
            self.timer(TIMER_SORTING, 250);
        }
        let within = self.place.borrow().folder().map(str::to_owned);
        self.generation.set(self.engine.search(text, category, self.noise.get(), sort, within));
    }

    /// Reads the folder again, or searches again.
    fn refresh(&self) {
        match self.mode() {
            Mode::Listing => self.relist(),
            _ => self.search(),
        }
    }

    fn relist(&self) {
        let generation = self.listed.get() + 1;
        self.listed.set(generation);
        self.lister.request(generation, self.place.borrow().clone());
    }

    /// Sorts by `by`, or reverses it if it already is, or goes back to the best matches.
    fn set_sort(&self, by: Order) {
        let sort = if by == Order::Best { Sort::default() } else { self.sort.get().then(by) };
        self.sort.set(sort);
        // Still used for now if it can't be saved.
        let _ = settings::set(&super::data_dir(), "sort", &sort.id());
        match self.mode() {
            Mode::Recent => {
                // The same files in another order, so the list stays up until they come.
                self.scroll.set(0.0);
                self.scroll_to.set(0.0);
                self.stale.set(true);
                self.search();
                self.invalidate();
            }
            Mode::Listing => self.show_listing(true),
            Mode::Search => self.query_changed(),
        }
    }

    pub fn engine_event(&self, event: Event) {
        match event {
            Event::Results => self.show_results(),
            Event::Status => {
                if self.visible() && self.engine.status() != Status::Live {
                    self.timer(TIMER_PROGRESS, 500);
                }
                self.invalidate();
            }
            Event::Changed => {
                if self.visible() {
                    // The recent list says for itself when it changes, and folders are watched.
                    if self.mode() == Mode::Search {
                        self.schedule_refresh();
                    }
                    // Asked for before the index had loaded, or before it had this folder.
                    if self.listing() && self.counts.borrow().is_empty() {
                        self.timer(TIMER_RELIST, RELIST_AFTER);
                    }
                    self.invalidate();
                }
            }
            Event::Recent => {
                if self.visible() && self.recent() {
                    self.schedule_refresh();
                }
            }
        }
    }

    fn schedule_refresh(&self) {
        // Restarting the timer on every change would starve it, as changes rarely stop.
        if !self.refresh_due.replace(true) {
            self.timer(TIMER_REFRESH, 1000);
        }
    }

    fn show_results(&self) {
        let Some(new) = self.engine.take_results() else { return };
        // A refresh waits for the full list, so a scrolled view doesn't jump.
        if new.generation != self.generation.get() || (new.partial && !self.stale.get()) || self.listing() {
            return;
        }
        self.stop_timer(TIMER_SORTING);
        let layout = self.layout();
        let (hits, total, changed) = match new.recent {
            Some(items) => {
                let mut meta = self.meta.borrow_mut();
                meta.clear();
                let mut changed = Vec::with_capacity(items.len());
                let mut hits = Vec::with_capacity(items.len());
                for item in items {
                    // App noise only shows when asked for, so it's faded too.
                    let hidden = item.hidden || recent::is_noise(&item.hit.path(), item.hit.is_dir);
                    meta.insert(item.hit.path(), Some(Meta { size: item.size, modified: item.modified, hidden }));
                    changed.push(item.changed);
                    hits.push(item.hit);
                }
                (hits, changed.len(), Some(changed))
            }
            None => (new.found.hits, new.found.total, None),
        };
        {
            let mut results = self.results.borrow_mut();
            let marked: HashSet<String> =
                self.marked.borrow().iter().filter_map(|&at| results.hits.get(at)).map(Hit::path).collect();
            let selected = if self.stale.replace(false) {
                0
            } else {
                // A background refresh must not slide a different file under the selection.
                let previous = results.hits.get(self.selected.get()).map(Hit::path);
                let found = previous.and_then(|path| hits.iter().position(|h| h.path() == path));
                if found.is_none() {
                    self.picked.set(false);
                }
                found.unwrap_or(0)
            };
            self.selected.set(selected);
            *self.marked.borrow_mut() = if marked.is_empty() {
                BTreeSet::new()
            } else {
                (0..hits.len()).filter(|&at| marked.contains(&hits[at].path())).collect()
            };
            *results = Results {
                total,
                query: (changed.is_none() && !new.query.is_empty()).then_some(new.query),
                hits,
                changed,
                elapsed_ms: new.elapsed.as_secs_f32() * 1000.0,
                ..Results::default()
            };
            let max = layout.max_scroll(results.hits.len());
            self.scroll.set(self.scroll.get().min(max));
            self.scroll_to.set(self.scroll_to.get().min(max));
        }
        self.invalidate();
    }

    /// Takes in what the lister found.
    pub fn listed(&self) {
        for found in self.lister.take() {
            match found {
                Listed::Entries { generation, place, entries } if generation == self.listed.get() => {
                    if place != *self.place.borrow() {
                        continue;
                    }
                    let fresh = *self.reading.borrow() != Reading::Read;
                    match entries {
                        Ok(entries) => {
                            if place == Place::Computer {
                                // The same drives and folders as the sidebar, and maybe newer.
                                *self.sides.borrow_mut() = browse::sidebar(&entries);
                            }
                            *self.entries.borrow_mut() = entries;
                            *self.reading.borrow_mut() = Reading::Read;
                        }
                        Err(why) => {
                            self.entries.borrow_mut().clear();
                            *self.reading.borrow_mut() = Reading::Failed(why);
                        }
                    }
                    self.show_listing(!fresh);
                }
                Listed::Counts { generation, counts } if generation == self.listed.get() => {
                    *self.counts.borrow_mut() = counts;
                    self.invalidate();
                }
                Listed::Changed { generation } if generation == self.listed.get() && self.listing() => {
                    self.timer(TIMER_RELIST, RELIST_AFTER);
                }
                _ => {}
            }
        }
    }

    /// Shows the folder's entries through the filters, in order. With `keep`, what was selected and
    /// marked stays so, wherever it has moved to.
    fn show_listing(&self, keep: bool) {
        if !self.listing() {
            return;
        }
        let place = self.place.borrow().clone();
        let (category, hidden) = (self.category.get(), self.hidden.get());
        let mut shown: Vec<Entry> =
            self.entries.borrow().iter().filter(|entry| browse::shows(entry, category, hidden)).cloned().collect();
        if place != Place::Computer {
            browse::arrange(&mut shown, self.sort.get());
        }
        let folder = place.folder().unwrap_or_default().to_owned();

        let (previous, was_marked) = {
            let results = self.results.borrow();
            let old = |at: usize| results.hits.get(at).filter(|_| keep && results.listing).map(Hit::path);
            let marked: HashSet<String> = self.marked.borrow().iter().filter_map(|&at| old(at)).collect();
            (self.selection().and_then(old), marked)
        };
        let mut results = Results { listing: true, ..Results::default() };
        for entry in shown {
            let folder = entry.folder.unwrap_or_else(|| folder.clone());
            let hit = Hit { name: entry.name, folder, is_dir: entry.is_dir };
            // Apps' own files, like dot folders in the profile, are faded along with hidden ones.
            let hidden = entry.hidden || recent::is_noise(&hit.path(), hit.is_dir);
            results.hits.push(hit);
            results.sizes.push(Some(Meta { size: entry.size, modified: entry.modified, hidden }));
            results.labels.push(entry.label);
            results.icons.push(entry.icon);
            results.notes.push(entry.note);
        }
        let rows = results.hits.len();
        results.total = rows;
        let find = |path: &str| results.hits.iter().position(|hit| browse::same_path(&hit.path(), path));
        let wanted = self.select_after.borrow().as_deref().and_then(find);
        let kept = previous.as_deref().map(|path| find(path).unwrap_or(self.selected.get().min(rows.max(1) - 1)));
        let marked: BTreeSet<usize> =
            (0..rows).filter(|&at| !was_marked.is_empty() && was_marked.contains(&results.hits[at].path())).collect();
        *self.results.borrow_mut() = results;
        *self.marked.borrow_mut() = marked;

        match wanted.or(kept).filter(|_| rows > 0) {
            Some(at) => {
                self.selected.set(at);
                self.anchor.set(at);
                self.picked.set(true);
            }
            None => {
                self.selected.set(0);
                self.picked.set(false);
            }
        }
        let max = self.layout().max_scroll(rows);
        self.scroll.set(self.scroll.get().min(max));
        self.scroll_to.set(self.scroll_to.get().min(max));
        if let Some(at) = wanted {
            self.select_after.borrow_mut().take();
            self.reveal_row(at);
            if self.rename_after.replace(false) {
                self.begin_rename();
            }
        }
        self.invalidate();
    }

    pub fn on_timer(&self, id: usize) {
        match id {
            TIMER_REFRESH => {
                if self.visible() && self.held() {
                    // Tried again at the next tick.
                    self.invalidate();
                    return;
                }
                self.stop_timer(id);
                self.refresh_due.set(false);
                if self.visible() && !self.stale.get() && !self.listing() {
                    self.search();
                }
            }
            TIMER_RELIST => {
                self.stop_timer(id);
                if self.visible() && self.listing() {
                    self.relist();
                }
            }
            TIMER_CHIPS => {
                let wanted = if self.mode() == Mode::Search { 1.0 } else { 0.0 };
                let at = self.chips.get();
                let next = if wanted > at { (at + CHIPS_STEP).min(wanted) } else { (at - CHIPS_STEP).max(wanted) };
                self.chips.set(next);
                if next == wanted {
                    self.stop_timer(id);
                }
                self.invalidate();
            }
            TIMER_NOTICE => {
                self.stop_timer(id);
                *self.notice.borrow_mut() = None;
                self.invalidate();
            }
            TIMER_WOBBLE => {
                let left = (self.wobble.get() - WOBBLE_STEP).max(0.0);
                self.wobble.set(left);
                if left == 0.0 {
                    self.stop_timer(id);
                }
                self.invalidate_rows(0.0..self.layout().header());
            }
            TIMER_AGES => {
                if !self.visible() {
                    self.stop_timer(id);
                } else if self.recent() {
                    self.invalidate();
                }
            }
            TIMER_UPDATES => {
                self.timer(id, UPDATE_CHECKS);
                self.check_for_update(false);
            }
            TIMER_SORTING => {
                if !self.visible() {
                    self.stop_timer(id);
                }
                let top = self.layout().height - FOOTER;
                self.invalidate_rows(top..f32::MAX);
            }
            TIMER_PROGRESS => {
                let status = self.engine.status();
                let tick = self.progress_ticks.get().wrapping_add(1);
                self.progress_ticks.set(tick);
                if !self.visible() || status == Status::Live {
                    self.stop_timer(id);
                } else if status == Status::Indexing
                    && tick.is_multiple_of(4)
                    && self.mode() == Mode::Search
                    && !self.stale.get()
                {
                    self.search();
                }
                self.invalidate();
            }
            _ => {}
        }
    }

    /// Says something in the footer for a moment.
    fn tell_user(&self, text: impl Into<String>) {
        *self.notice.borrow_mut() = Some(text.into());
        self.timer(TIMER_NOTICE, NOTICE_FOR);
        self.invalidate();
    }

    fn scroll_by(&self, amount: f32) {
        self.finish_rename(false, true);
        let max = self.layout().max_scroll(self.results.borrow().hits.len());
        self.scroll_to.set((self.scroll_to.get() + amount).clamp(0.0, max));
        // Wheel turns keep coming while it moves, and only the first one starts it.
        if self.scrolled.get().is_none() {
            self.scrolled.set(Some(Instant::now()));
            self.frames.start();
        }
    }

    /// Moves the list on by however long the last frame took, so it glides at the screen's rate.
    pub fn frame(&self) {
        self.frames.arrived();
        let Some(last) = self.scrolled.get() else {
            self.frames.stop();
            return;
        };
        let now = Instant::now();
        // A frame held up by something slow doesn't jump the whole way.
        let elapsed = now.duration_since(last).as_secs_f32().min(0.05);
        let (at, to) = (self.scroll.get(), self.scroll_to.get());
        let next = to + (at - to) * (-elapsed / SCROLL_EASE).exp();
        if (to - next).abs() < 0.5 {
            self.scroll.set(to);
            self.scrolled.set(None);
            self.frames.stop();
        } else {
            self.scroll.set(next);
            self.scrolled.set(Some(now));
        }
        let top = self.layout().list().y;
        self.invalidate_rows(top..f32::MAX);
    }

    pub fn wheel(&self, delta: i16) {
        let layout = self.layout();
        let rows = if layout.cards {
            1.0
        } else if layout.compact {
            3.0
        } else {
            2.0
        };
        self.scroll_by(-(delta as f32) / 120.0 * layout.row_height() * rows);
    }

    /// Moves the selection, or with `extend` grows it from where it started.
    fn move_selection(&self, amount: isize, extend: bool) {
        let rows = self.results.borrow().hits.len();
        if rows == 0 {
            return;
        }
        let selected = match self.selection() {
            Some(at) => at.saturating_add_signed(amount).min(rows - 1),
            None => 0,
        };
        if extend {
            let anchor = self.anchor.get().min(rows - 1);
            *self.marked.borrow_mut() = (anchor.min(selected)..=anchor.max(selected)).collect();
        } else {
            self.marked.borrow_mut().clear();
            self.anchor.set(selected);
        }
        self.selected.set(selected);
        self.picked.set(true);
        self.reveal_row(selected);
        self.invalidate();
    }

    /// Scrolls just enough for row `at` to show.
    fn reveal_row(&self, at: usize) {
        let (layout, list) = (self.layout(), self.layout().list());
        let row = layout.row(at, 0.0);
        // Cards keep the room around them in view.
        let pad = if layout.cards { 4.0 } else { 0.0 };
        let top = row.y - list.y - pad;
        let lowest = row.y + row.h + pad - list.y - list.h;
        let target = self.scroll_to.get().max(lowest).min(top).max(0.0);
        self.scroll.set(target);
        self.scroll_to.set(target);
    }

    fn select_only(&self, row: usize) {
        self.marked.borrow_mut().clear();
        self.selected.set(row);
        self.anchor.set(row);
        self.picked.set(true);
    }

    fn select_all(&self) {
        let rows = self.results.borrow().hits.len();
        if rows > 0 {
            *self.marked.borrow_mut() = (0..rows).collect();
            self.picked.set(true);
            self.invalidate();
        }
    }

    fn selected_hit(&self) -> Option<Hit> {
        if self.stale.get() {
            return None;
        }
        self.results.borrow().hits.get(self.selection()?).cloned()
    }

    /// The marked rows, or else the selected one.
    fn chosen(&self) -> Vec<Hit> {
        let marked = self.marked.borrow();
        if marked.is_empty() || self.stale.get() {
            return self.selected_hit().into_iter().collect();
        }
        let results = self.results.borrow();
        marked.iter().filter_map(|&at| results.hits.get(at).cloned()).collect()
    }

    fn chosen_paths(&self) -> Vec<String> {
        self.chosen().iter().map(Hit::path).collect()
    }

    fn open(&self, action: OpenAs) {
        let Some(hit) = self.selected_hit() else { return };
        let path = hit.path();
        match action {
            OpenAs::Open if hit.is_dir => self.go(Place::Folder(browse::normalize(&path)), None),
            OpenAs::Open if shell::safe_action(&hit) == OpenAs::Open => shell::launch(&hit, OpenAs::Open),
            _ => self.reveal(&path),
        }
    }

    /// Goes to the folder `path` is in, with it selected.
    fn reveal(&self, path: &str) {
        let path = browse::normalize(path);
        let place = browse::parent(&path).map_or(Place::Computer, Place::Folder);
        self.go(place, Some(path));
    }

    /// Where the window is now, to come back to.
    fn here(&self) -> Visit {
        let selected = self.listing().then(|| self.selected_hit()).flatten().map(|hit| hit.path());
        Visit { place: self.place.borrow().clone(), selected }
    }

    /// Goes somewhere, remembering where it was for Back.
    fn go(&self, place: Place, select: Option<String>) {
        let here = self.here();
        if here.place != place {
            self.history.borrow_mut().leave(here);
        }
        self.arrive(Visit { place, selected: select });
    }

    fn go_back(&self) {
        let to = self.history.borrow_mut().back(self.here());
        if let Some(visit) = to {
            self.arrive(visit);
        }
    }

    fn go_forward(&self) {
        let to = self.history.borrow_mut().forward(self.here());
        if let Some(visit) = to {
            self.arrive(visit);
        }
    }

    /// Up a folder, with the one just left selected.
    fn go_up(&self) {
        let place = self.place.borrow().clone();
        if let Some(up) = place.up() {
            self.go(up, place.folder().map(str::to_owned));
        }
    }

    fn arrive(&self, visit: Visit) {
        let same = *self.place.borrow() == visit.place;
        *self.place.borrow_mut() = visit.place;
        *self.select_after.borrow_mut() = visit.selected;
        self.rename_after.set(false);
        self.settings.set(false);
        self.hover.set(Target::None);
        if !same {
            self.entries.borrow_mut().clear();
            self.counts.borrow_mut().clear();
            *self.reading.borrow_mut() = Reading::Loading;
            *self.results.borrow_mut() = Results::default();
        }
        self.retitle();
        if self.text().is_empty() {
            self.query_changed();
        } else {
            // Calls `query_changed`.
            self.set_text("");
        }
    }

    /// Names the window and the search box after where it is.
    fn retitle(&self) {
        let place = self.place.borrow().clone();
        let (title, cue) = match &place {
            Place::Everywhere => ("Everywhere".to_owned(), "Search files and folders".to_owned()),
            Place::Computer => ("This PC - Everywhere".to_owned(), "Search files and folders".to_owned()),
            Place::Folder(_) => (format!("{} - Everywhere", place.title()), format!("Search in {}", place.title())),
        };
        let (title, cue) = (wide(&title), wide(&cue));
        // SAFETY: both strings are NUL-terminated and copied by the calls.
        unsafe {
            let _ = SetWindowTextW(self.window, PCWSTR(title.as_ptr()));
            SendMessageW(self.edit, EM_SETCUEBANNER, Some(WPARAM(1)), Some(LPARAM(cue.as_ptr() as isize)));
        }
    }

    /// A folder or file typed into the search box, to go to on Enter.
    fn typed_place(&self) -> Option<(Place, Option<String>)> {
        place_of(&self.text())
    }

    /// Shows a folder, or a file in its folder, as asked for on the command line.
    pub fn open_path(&self, path: &str) {
        match place_of(path) {
            Some((place, select)) => self.go(place, select),
            None => self.tell_user(format!("Couldn't find {path}")),
        }
    }

    /// Puts where it is into the search box, to type another path over.
    fn edit_address(&self) {
        let Some(folder) = self.place.borrow().folder().map(str::to_owned) else { return };
        self.set_text(&folder);
        // SAFETY: plain message.
        unsafe { SendMessageW(self.edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1))) };
    }

    fn copy_paths(&self) {
        let paths = self.chosen_paths();
        if !paths.is_empty() {
            let _ = shell::copy_text(self.window, &paths.join("\r\n"));
        }
    }

    /// Copies or cuts the chosen files, for pasting here or in Explorer.
    fn put_on_clipboard(&self, cut: bool) {
        let paths: Vec<String> = self.chosen().iter().filter(|hit| !hit.name.is_empty()).map(Hit::path).collect();
        if paths.is_empty() {
            return;
        }
        let what = items(paths.len());
        match files::put_files(self.window, &paths, cut) {
            Ok(()) if cut => self.tell_user(format!("Cut {what}. Paste them in a folder to move them")),
            Ok(()) => self.tell_user(format!("Copied {what}")),
            Err(_) => self.tell_user("Another app is using the clipboard"),
        }
    }

    /// Pastes files from the clipboard into the folder being shown. Returns false if there were none.
    fn paste(&self) -> bool {
        let Some(folder) = self.place.borrow().folder().map(str::to_owned) else { return false };
        let Some((paths, cut)) = files::clipboard_files(self.window) else { return false };
        self.transfer(paths, folder, cut);
        if cut {
            // Explorer does the same, so the files aren't moved twice.
            files::clear_clipboard(self.window);
        }
        true
    }

    fn transfer(&self, mut from: Vec<String>, to: String, moving: bool) {
        // Copies into the folder they're already in are numbered, as new folders are.
        let mut renamed: Vec<(String, String)> = Vec::new();
        if !moving {
            from.retain(|path| {
                let Some((parent, name)) = path.rsplit_once('\\') else { return true };
                if !browse::same_path(parent, &to) {
                    return true;
                }
                let chosen: Vec<String> = renamed.iter().map(|(_, name)| name.clone()).collect();
                let copy = browse::copy_name(&to, name, std::path::Path::new(path).is_dir(), &chosen);
                renamed.push((path.clone(), copy));
                false
            });
        }
        let first = renamed.first().map(|(_, name)| name.as_str());
        if let Some(first) = first.or_else(|| from.first().and_then(|path| path.rsplit('\\').next())) {
            *self.select_after.borrow_mut() = Some(browse::join(&to, first));
        }
        let op = if moving { Op::Move { from, to } } else { Op::Copy { from, to, renamed } };
        let post = super::poster(self.window);
        files::run(self.window, op, move || post(WM_FILES_DONE));
    }

    /// To the Recycle Bin, or with `permanent` gone for good once Windows has asked.
    fn delete(&self, permanent: bool) {
        let paths: Vec<String> = self.chosen().iter().filter(|hit| !hit.name.is_empty()).map(Hit::path).collect();
        if paths.is_empty() {
            return;
        }
        let op = if permanent { Op::Delete(paths) } else { Op::Recycle(paths) };
        let post = super::poster(self.window);
        files::run(self.window, op, move || post(WM_FILES_DONE));
    }

    /// A file operation finished, so the list should show what it did.
    pub fn files_done(&self) {
        match self.mode() {
            Mode::Listing => self.relist(),
            _ => self.schedule_refresh(),
        }
    }

    fn new_folder(&self) {
        let Some(folder) = self.place.borrow().folder().map(str::to_owned) else { return };
        let path = browse::join(&folder, &browse::new_folder_name(&folder));
        match std::fs::create_dir(&path) {
            Ok(()) => {
                *self.select_after.borrow_mut() = Some(path);
                self.rename_after.set(true);
                if self.text().is_empty() {
                    self.relist();
                } else {
                    self.set_text("");
                }
            }
            Err(error) => self.tell_user(format!("Couldn't make a folder here. {error}")),
        }
    }

    fn properties(&self) {
        let mut paths = self.chosen_paths();
        if paths.is_empty()
            && let Some(folder) = self.place.borrow().folder()
        {
            paths.push(folder.to_owned());
        }
        if !paths.is_empty() && files::properties(self.window, &paths).is_err() {
            self.tell_user("Windows couldn't show the properties");
        }
    }

    /// Shows folders as cards, or as a list.
    fn set_cards(&self, on: bool) {
        if self.cards.replace(on) == on {
            return;
        }
        let _ = settings::set(&super::data_dir(), "view", if on { "cards" } else { "list" });
        self.finish_rename(false, true);
        let max = self.layout().max_scroll(self.results.borrow().hits.len());
        self.scroll.set(self.scroll.get().min(max));
        self.scroll_to.set(self.scroll.get());
        if let Some(at) = self.selection() {
            self.reveal_row(at);
        }
        self.invalidate();
    }

    fn toggle_hidden(&self) {
        let on = !self.hidden.get();
        self.hidden.set(on);
        let _ = settings::set(&super::data_dir(), "hidden", if on { "on" } else { "off" });
        self.show_listing(true);
        self.tell_user(if on { "Showing hidden files" } else { "Hiding hidden files" });
    }

    /// Shows the box for renaming the selected file over its name.
    fn begin_rename(&self) {
        let Some(hit) = self.selected_hit().filter(|hit| !hit.name.is_empty()) else { return };
        self.marked.borrow_mut().clear();
        let at = self.selected.get();
        self.reveal_row(at);
        self.invalidate();
        let layout = self.layout();
        let r = layout.name_box(layout.row(at, self.scroll.get()));
        let scale = self.scale();
        let px = |v: f32| (v * scale).round() as i32;
        let name = wide(&hit.name);
        // The extension stays unselected, as in Explorer.
        let stem = match hit.name.rfind('.') {
            Some(dot) if !hit.is_dir && dot > 0 => hit.name[..dot].encode_utf16().count(),
            _ => name.len() - 1,
        };
        *self.renaming.borrow_mut() = Some(hit.path());
        // SAFETY: plain window management on our own controls; `name` is NUL-terminated.
        unsafe {
            SendMessageW(self.renamer, WM_SETFONT, Some(WPARAM(self.rename_font().0 as usize)), Some(LPARAM(1)));
            let _ = SetWindowTextW(self.renamer, PCWSTR(name.as_ptr()));
            let flags = SWP_NOZORDER | SWP_SHOWWINDOW;
            let _ = SetWindowPos(self.renamer, None, px(r.x), px(r.y), px(r.w), px(r.h), flags);
            SendMessageW(self.renamer, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(stem as isize)));
            let _ = SetFocus(Some(self.renamer));
        }
    }

    fn rename_font(&self) -> HFONT {
        let font = self.rename_font.get();
        if !font.is_invalid() {
            return font;
        }
        let family = wide(self.theme.get().shape().fonts.regular);
        // SAFETY: the name is NUL-terminated; the font is freed when the size or theme changes.
        let font = unsafe {
            CreateFontW(
                -(14.0 * self.scale()).round() as i32,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                PCWSTR(family.as_ptr()),
            )
        };
        self.rename_font.set(font);
        font
    }

    /// Hides the rename box, renaming if `commit`. `refocus` is false while focus is already moving.
    pub fn finish_rename(&self, commit: bool, refocus: bool) {
        let Some(path) = self.renaming.borrow_mut().take() else { return };
        // SAFETY: plain window management; the buffer has room for the text and its terminator.
        let name = unsafe {
            let mut buf = vec![0u16; GetWindowTextLengthW(self.renamer) as usize + 1];
            let len = GetWindowTextW(self.renamer, &mut buf) as usize;
            let _ = ShowWindow(self.renamer, SW_HIDE);
            if refocus {
                let _ = SetFocus(Some(self.edit));
            }
            String::from_utf16_lossy(&buf[..len])
        };
        let name = name.trim().to_owned();
        if !commit || path.rsplit('\\').next() == Some(name.as_str()) {
            return;
        }
        if !browse::valid_name(&name) {
            self.tell_user("A name can't be empty, end in a dot or hold \\ / : * ? \" < > |");
            return;
        }
        let Some(folder) = browse::parent(&path) else { return };
        *self.select_after.borrow_mut() = Some(browse::join(&folder, &name));
        let post = super::poster(self.window);
        files::run(self.window, Op::Rename { path, name }, move || post(WM_FILES_DONE));
    }

    fn set_category(&self, category: Category) {
        self.category.set(category);
        self.query_changed();
    }

    fn toggle_settings(&self) {
        self.finish_rename(false, true);
        self.settings.set(!self.settings.get());
        self.hover.set(Target::None);
        self.invalidate();
    }

    fn toggle_colored(&self) {
        let on = !self.colored.get();
        self.colored.set(on);
        let _ = settings::set(&super::data_dir(), "icons", if on { "colored" } else { "plain" });
        self.invalidate();
    }

    fn toggle_fade(&self) {
        let on = !self.fade.get();
        self.fade.set(on);
        let _ = settings::set(&super::data_dir(), "fade", if on { "on" } else { "off" });
        self.invalidate();
    }

    fn toggle_noise(&self) {
        self.noise.set(!self.noise.get());
        self.query_changed();
    }

    /// Whether the search box has text selected, which Ctrl+C and Ctrl+X are then for.
    fn text_selected(&self) -> bool {
        let (start, end) = self.edit_selection();
        start != end
    }

    /// Where the search box's selection starts and ends.
    fn edit_selection(&self) -> (u32, u32) {
        let (mut start, mut end) = (0u32, 0u32);
        // SAFETY: both out-pointers are valid.
        unsafe {
            SendMessageW(
                self.edit,
                EM_GETSEL,
                Some(WPARAM(&raw mut start as usize)),
                Some(LPARAM(&raw mut end as isize)),
            );
        }
        (start, end)
    }

    /// Delete is for the text while there's any after the caret, then for the chosen files.
    fn delete_is_for_files(&self) -> bool {
        let (start, end) = self.edit_selection();
        let length = self.text().encode_utf16().count() as u32;
        start == end && end == length && self.selection().is_some()
    }

    /// Returns true if the key was handled and the edit control should not see it.
    pub fn key(&self, key: VIRTUAL_KEY, ctrl: bool, shift: bool, alt: bool) -> bool {
        let layout = self.layout();
        let across = layout.across() as isize;
        let page = ((layout.list().h / layout.row_height()) as isize).max(1) * across;
        let empty = self.text().is_empty();
        let browsing = *self.place.borrow() != Place::Everywhere;
        if alt {
            match key {
                VK_LEFT => self.go_back(),
                VK_RIGHT => self.go_forward(),
                VK_UP => self.go_up(),
                VK_HOME => self.go(Place::Everywhere, None),
                VK_D => self.edit_address(),
                VK_RETURN => self.properties(),
                _ => return false,
            }
            return true;
        }
        match key {
            VK_DOWN => self.move_selection(across, shift),
            VK_UP => self.move_selection(-across, shift),
            // Along a line of cards.
            VK_RIGHT if empty && layout.cards => self.move_selection(1, shift),
            VK_LEFT if empty && layout.cards => self.move_selection(-1, shift),
            VK_NEXT => self.move_selection(page, shift),
            VK_PRIOR => self.move_selection(-page, shift),
            VK_HOME if empty => self.move_selection(isize::MIN, shift),
            VK_END if empty => self.move_selection(isize::MAX, shift),
            VK_RETURN if ctrl => self.open(OpenAs::Reveal),
            VK_RETURN => match self.typed_place() {
                Some((place, select)) => self.go(place, select),
                None => self.open(OpenAs::Open),
            },
            VK_ESCAPE if self.settings.get() => self.toggle_settings(),
            VK_ESCAPE if !empty => self.set_text(""),
            VK_OEM_COMMA if ctrl => self.toggle_settings(),
            VK_ESCAPE => self.hide(),
            VK_C if ctrl && shift => self.copy_paths(),
            VK_C if ctrl && !self.text_selected() && self.selection().is_some() => self.put_on_clipboard(false),
            VK_X if ctrl && !self.text_selected() && self.selection().is_some() => self.put_on_clipboard(true),
            VK_V if ctrl && files::clipboard_has_files() => return self.paste(),
            VK_A if ctrl && empty => self.select_all(),
            VK_BACK if ctrl => self.delete_word(),
            VK_BACK if empty && browsing => self.go_up(),
            VK_DELETE if self.delete_is_for_files() => self.delete(shift),
            VK_F2 => self.begin_rename(),
            VK_APPS => self.keyboard_menu(),
            VK_F10 if shift => self.keyboard_menu(),
            VK_F5 => self.refresh(),
            VK_F4 => self.edit_address(),
            VK_L if ctrl => self.edit_address(),
            VK_N if ctrl && shift => self.new_folder(),
            VK_H if ctrl && self.recent() => self.toggle_noise(),
            VK_H if ctrl && self.listing() => self.toggle_hidden(),
            // As in Explorer: large icons, and details.
            VK_2 if ctrl && shift && self.listing() => self.set_cards(true),
            VK_6 if ctrl && shift && self.listing() => self.set_cards(false),
            VK_1 if ctrl => self.set_sort(Order::Name),
            VK_2 if ctrl => self.set_sort(Order::Size),
            VK_3 if ctrl => self.set_sort(Order::Date),
            VK_0 if ctrl => self.set_sort(Order::Best),
            VK_TAB => {
                let all = Category::ALL;
                let at = all.iter().position(|&c| c == self.category.get()).unwrap_or(0);
                let step = if shift { all.len() - 1 } else { 1 };
                self.set_category(all[(at + step) % all.len()]);
            }
            _ => return false,
        }
        true
    }

    /// The mouse's back and forward buttons, and keyboards' browser keys.
    pub fn app_command(&self, command: u32) -> bool {
        const BACK: u32 = 1;
        const FORWARD: u32 = 2;
        match command {
            BACK => self.go_back(),
            FORWARD => self.go_forward(),
            _ => return false,
        }
        true
    }

    fn delete_word(&self) {
        let (mut start, mut end) = (0u32, 0u32);
        let empty = [0u16];
        // SAFETY: both out-pointers are valid and the replacement is NUL-terminated.
        unsafe {
            SendMessageW(
                self.edit,
                EM_GETSEL,
                Some(WPARAM(&raw mut start as usize)),
                Some(LPARAM(&raw mut end as isize)),
            );
            if start == end {
                let text: Vec<u16> = self.text().encode_utf16().collect();
                let mut at = (start as usize).min(text.len());
                while at > 0 && text[at - 1] == b' ' as u16 {
                    at -= 1;
                }
                while at > 0 && text[at - 1] != b' ' as u16 {
                    at -= 1;
                }
                SendMessageW(self.edit, EM_SETSEL, Some(WPARAM(at)), Some(LPARAM(end as isize)));
            }
            SendMessageW(self.edit, EM_REPLACESEL, Some(WPARAM(1)), Some(LPARAM(empty.as_ptr() as isize)));
        }
    }

    fn crumb_labels(&self) -> Vec<String> {
        self.place.borrow().crumbs().into_iter().map(|(name, _)| name).collect()
    }

    fn target(&self, x: i32, y: i32) -> (Target, f32) {
        let scale = self.scale();
        let (x, y) = (x as f32 / scale, y as f32 / scale);
        let clear = !self.text().is_empty();
        let rows = self.results.borrow().hits.len();
        let crumbs = self.crumb_labels();
        let groups: Vec<bool> = self.sides.borrow().iter().map(|side| side.group).collect();
        (self.layout().hit(x, y, rows, self.scroll.get(), clear, THEMES.len(), &crumbs, &groups), y)
    }

    fn drag_to(&self, y: f32) {
        let layout = self.layout();
        let rows = self.results.borrow().hits.len();
        let Some(thumb) = layout.thumb(rows, 0.0) else { return };
        let list = layout.list();
        let fraction = ((y - list.y - thumb.h / 2.0) / (list.h - thumb.h).max(1.0)).clamp(0.0, 1.0);
        let at = fraction * layout.max_scroll(rows);
        self.scroll.set(at);
        self.scroll_to.set(at);
        self.invalidate();
    }

    pub fn mouse_move(&self, x: i32, y: i32) {
        // Windows also sends moves when the pointer hasn't.
        if self.pointed.get().is_none_or(|(_, was_x, was_y)| (was_x, was_y) != (x, y)) {
            self.pointed.set(Some((Instant::now(), x, y)));
        }
        let (target, y) = self.target(x, y);
        if self.dragging.get() {
            self.drag_to(y);
            return;
        }
        let mut track = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: self.window,
            dwHoverTime: 0,
        };
        let cursor = match target {
            Target::Chip(_)
            | Target::Noise
            | Target::Clear
            | Target::Gear
            | Target::Theme(_)
            | Target::Switch(_)
            | Target::Sort(_)
            | Target::Back
            | Target::Forward
            | Target::Up
            | Target::Crumb(_)
            | Target::Side(_)
            | Target::Cards(_)
            | Target::Filter => IDC_HAND,
            _ => IDC_ARROW,
        };
        // SAFETY: `track` is initialized; system cursors need no cleanup.
        unsafe {
            let _ = TrackMouseEvent(&mut track);
            if let Ok(cursor) = LoadCursorW(None, cursor) {
                SetCursor(Some(cursor));
            }
        }
        if self.hover.replace(target) != target {
            self.invalidate();
        }
    }

    pub fn mouse_leave(&self) {
        self.hover.set(Target::None);
        self.invalidate();
    }

    pub fn mouse_down(&self, x: i32, y: i32, double: bool) {
        let (target, y_dip) = self.target(x, y);
        match target {
            Target::Chip(category) => self.set_category(category),
            Target::Clear => self.set_text(""),
            Target::Noise => self.toggle_noise(),
            Target::Gear => self.toggle_settings(),
            Target::Theme(at) => self.set_theme(THEMES[at]),
            Target::Switch(0) => self.toggle_colored(),
            Target::Switch(_) => self.toggle_fade(),
            Target::Sort(by) => self.set_sort(by),
            Target::Back => self.go_back(),
            Target::Forward => self.go_forward(),
            Target::Up => self.go_up(),
            Target::Side(at) => {
                let place = self.sides.borrow().get(at).map(|side| side.place.clone());
                if let Some(place) = place {
                    self.go(place, None);
                }
            }
            Target::Filter => self.set_category(Category::All),
            Target::Cards(on) => self.set_cards(on),
            Target::Crumb(at) => {
                let crumbs = self.place.borrow().crumbs();
                if let Some((_, place)) = crumbs.into_iter().nth(at) {
                    let select = self.place.borrow().folder().map(str::to_owned);
                    self.go(place, select);
                }
            }
            Target::Row(row) => self.click_row(row, x, y, double),
            Target::Scrollbar => {
                self.dragging.set(true);
                // SAFETY: released on button up.
                unsafe { SetCapture(self.window) };
                self.drag_to(y_dip);
            }
            Target::None => {}
        }
        // SAFETY: plain focus change.
        let _ = unsafe { SetFocus(Some(self.edit)) };
    }

    fn click_row(&self, row: usize, x: i32, y: i32, double: bool) {
        let (ctrl, shift) = (pressed(VK_CONTROL), pressed(VK_SHIFT));
        let path = self.results.borrow().hits.get(row).map(Hit::path);
        // A refresh between the two clicks can put another file there.
        let again = self.pressed.replace(path.clone()) == path;
        if double {
            if again {
                self.select_only(row);
                self.open(OpenAs::Open);
            }
            return;
        }
        let in_marked = self.marked.borrow().contains(&row);
        if ctrl {
            let mut marked = self.marked.borrow_mut();
            if marked.is_empty()
                && let Some(at) = self.selection()
            {
                marked.insert(at);
            }
            if !marked.remove(&row) {
                marked.insert(row);
            }
            self.selected.set(row);
            self.anchor.set(row);
            self.picked.set(true);
        } else if shift {
            let anchor = if self.picked.get() { self.anchor.get() } else { row };
            *self.marked.borrow_mut() = (anchor.min(row)..=anchor.max(row)).collect();
            self.selected.set(row);
            self.picked.set(true);
        } else if in_marked {
            // Kept for dragging, and narrowed to this one if it turns out to be a click.
            self.selected.set(row);
        } else {
            self.select_only(row);
        }
        self.invalidate();
        // SAFETY: paints straight away, so the row looks selected while it's dragged.
        unsafe {
            let _ = UpdateWindow(self.window);
        }
        if ctrl || shift {
            return;
        }
        let mut at = POINT { x, y };
        // SAFETY: plain conversions and queries on our own window.
        let dragged = unsafe {
            let _ = ClientToScreen(self.window, &mut at);
            DragDetect(self.window, at).as_bool()
        };
        if dragged {
            let paths: Vec<String> = self.chosen().iter().filter(|hit| !hit.name.is_empty()).map(Hit::path).collect();
            if !paths.is_empty() && files::drag_out(&paths).is_err() {
                self.tell_user("Couldn't drag these");
            }
        } else if in_marked {
            self.select_only(row);
            self.invalidate();
        }
    }

    pub fn mouse_up(&self) {
        if self.dragging.replace(false) {
            // SAFETY: we hold the capture.
            let _ = unsafe { ReleaseCapture() };
        }
    }

    /// Files dropped from Explorer or another app: into the folder they're dropped on, or else the
    /// one being shown. Shift moves and Ctrl copies, otherwise it's a move within a drive.
    pub fn dropped(&self, drop: HDROP) {
        let (paths, at) = files::take_drop(drop);
        let (target, _) = self.target(at.x, at.y);
        let onto = match target {
            Target::Row(row) => self.results.borrow().hits.get(row).filter(|hit| hit.is_dir).map(Hit::path),
            Target::Side(at) => self.side_folder(at),
            _ => None,
        };
        let Some(to) = onto.or_else(|| self.place.borrow().folder().map(str::to_owned)) else {
            self.tell_user("Open a folder to drop files into it");
            return;
        };
        if paths.is_empty() || paths.iter().any(|path| browse::same_path(path, &to)) {
            return;
        }
        let moving = if pressed(VK_SHIFT) {
            true
        } else if pressed(VK_CONTROL) {
            false
        } else {
            files::moves_by_default(&paths, &to)
        };
        let already =
            |path: &String| browse::parent(&browse::normalize(path)).is_some_and(|p| browse::same_path(&p, &to));
        if moving && paths.iter().all(already) {
            return;
        }
        self.transfer(paths, to, moving);
    }

    pub fn right_click(&self, x: i32, y: i32) {
        let (target, y_dip) = self.target(x, y);
        match target {
            Target::Row(row) => {
                if !self.marked.borrow().contains(&row) {
                    self.select_only(row);
                }
                self.selected.set(row);
                self.picked.set(true);
                self.invalidate();
                self.row_menu(None);
            }
            Target::Side(at) => {
                if let Some(folder) = self.side_folder(at) {
                    self.place_menu(folder);
                }
            }
            Target::None if self.layout().list().contains(x as f32 / self.scale(), y_dip) && self.listing() => {
                self.marked.borrow_mut().clear();
                self.picked.set(false);
                self.invalidate();
                self.folder_menu(None);
            }
            _ => {}
        }
    }

    /// The folder a place in the sidebar is, if it is one.
    fn side_folder(&self, at: usize) -> Option<String> {
        self.sides.borrow().get(at)?.place.folder().map(str::to_owned)
    }

    /// Shows a menu in the window's theme at `at` on screen, or at the pointer.
    fn popup(&self, entries: Vec<Line>, at: Option<POINT>) -> Option<usize> {
        popup::show(self.window, self.theme.get(), self.palette(), self.scale(), at, entries)
    }

    /// For the chosen files: ours, the apps they open with and apps' own commands for them. What
    /// needs an app's shell extension is in Windows' menu, under Show more options.
    fn row_menu(&self, at: Option<POINT>) {
        // Taken now, as results can refresh while the menu is open.
        let hits = self.chosen();
        let Some(first) = hits.first().cloned() else { return };
        let paths: Vec<String> = hits.iter().map(Hit::path).collect();
        let single = hits.len() == 1;
        let file = single && !first.is_dir;
        let verbs = if single { verbs::for_path(&paths[0], first.is_dir, pressed(VK_SHIFT)) } else { Vec::new() };
        let apps = if file { verbs::open_with(&paths[0]) } else { Vec::new() };

        let mut entries: Vec<Line> = Vec::new();
        if single {
            entries.push(Item::new(MENU_OPEN, "Open").icon(glyph::OPEN).keys("Enter").strong().into());
        }
        if file {
            let mut with: Vec<Line> =
                apps.iter().enumerate().map(|(at, app)| Item::new(MENU_APPS + at, app.name.clone()).into()).collect();
            if !with.is_empty() {
                with.push(Line::Separator);
            }
            with.push(Item::new(MENU_CHOOSE_APP, "Choose another app").into());
            entries.push(Item::new(0, "Open with").icon(glyph::OPEN_WITH).submenu(with).into());
        }
        entries
            .extend(verbs.iter().enumerate().map(|(at, verb)| Item::new(MENU_VERBS + at, verb.label.clone()).into()));
        entries.extend([
            Line::Separator,
            Item::new(MENU_CUT, "Cut").icon(glyph::CUT).keys("Ctrl+X").into(),
            Item::new(MENU_COPY, "Copy").icon(glyph::COPY).keys("Ctrl+C").into(),
        ]);
        if single {
            entries.push(Item::new(MENU_RENAME, "Rename").icon(glyph::RENAME).keys("F2").into());
        }
        entries.extend([
            Item::new(MENU_DELETE, "Delete").icon(glyph::DELETE).keys("Delete").into(),
            Line::Separator,
            Item::new(MENU_COPY_PATH, "Copy path").icon(glyph::PATH).keys("Ctrl+Shift+C").into(),
        ]);
        if !self.listing() {
            entries.push(Item::new(MENU_REVEAL, "Show in folder").icon(glyph::FOLDER).keys("Ctrl+Enter").into());
        }
        if single {
            entries.push(Item::new(MENU_EXPLORER, "Show in Windows Explorer").icon(glyph::EXPLORER).into());
        }
        if single && first.is_dir {
            entries.push(Item::new(MENU_TERMINAL, "Open in Terminal").icon(glyph::TERMINAL).into());
        }
        entries.extend([
            Line::Separator,
            Item::new(MENU_PROPERTIES, "Properties").icon(glyph::PROPERTIES).keys("Alt+Enter").into(),
            Item::new(MENU_MORE, "Show more options").icon(glyph::MORE).into(),
        ]);

        match self.popup(entries, at) {
            Some(MENU_OPEN) => self.open(OpenAs::Open),
            Some(MENU_CHOOSE_APP) => verbs::choose_app(self.window, &paths[0]),
            Some(id) if (MENU_APPS..MENU_VERBS).contains(&id) => {
                if let Some(app) = apps.get(id - MENU_APPS) {
                    verbs::open_in(app, &paths[0]);
                }
            }
            Some(id) if id >= MENU_VERBS => {
                if let Some(verb) = verbs.get(id - MENU_VERBS) {
                    verbs::run(self.window, &paths[0], &verb.name);
                }
            }
            Some(MENU_CUT) => self.put_on_clipboard(true),
            Some(MENU_COPY) => self.put_on_clipboard(false),
            Some(MENU_RENAME) => self.begin_rename(),
            Some(MENU_DELETE) => self.delete(pressed(VK_SHIFT)),
            Some(MENU_COPY_PATH) => drop(shell::copy_text(self.window, &paths.join("\r\n"))),
            Some(MENU_REVEAL) => self.reveal(&first.path()),
            Some(MENU_EXPLORER) => shell::launch(&first, OpenAs::Reveal),
            Some(MENU_TERMINAL) => files::terminal(&first.path()),
            Some(MENU_PROPERTIES) => self.properties(),
            Some(MENU_MORE) => match files::more_options(self.window, &paths) {
                Picked::Rename => self.begin_rename(),
                Picked::Open => self.open(OpenAs::Open),
                Picked::Delete => self.delete(pressed(VK_SHIFT)),
                Picked::Done | Picked::Nothing => {}
            },
            _ => {}
        }
    }

    /// For a place in the sidebar.
    fn place_menu(&self, folder: String) {
        let verbs = verbs::for_path(&folder, true, pressed(VK_SHIFT));
        let mut entries: Vec<Line> = vec![Item::new(MENU_OPEN, "Open").icon(glyph::OPEN).strong().into()];
        entries
            .extend(verbs.iter().enumerate().map(|(at, verb)| Item::new(MENU_VERBS + at, verb.label.clone()).into()));
        entries.extend([
            Line::Separator,
            Item::new(MENU_COPY_PATH, "Copy path").icon(glyph::PATH).into(),
            Item::new(MENU_EXPLORER, "Show in Windows Explorer").icon(glyph::EXPLORER).into(),
            Item::new(MENU_TERMINAL, "Open in Terminal").icon(glyph::TERMINAL).into(),
            Line::Separator,
            Item::new(MENU_PROPERTIES, "Properties").icon(glyph::PROPERTIES).into(),
            Item::new(MENU_MORE, "Show more options").icon(glyph::MORE).into(),
        ]);
        let paths = [folder.clone()];
        match self.popup(entries, None) {
            Some(MENU_OPEN) => self.go(Place::Folder(folder), None),
            Some(id) if id >= MENU_VERBS => {
                if let Some(verb) = verbs.get(id - MENU_VERBS) {
                    verbs::run(self.window, &folder, &verb.name);
                }
            }
            Some(MENU_COPY_PATH) => drop(shell::copy_text(self.window, &folder)),
            Some(MENU_EXPLORER) => shell::launch(&Hit { name: String::new(), folder, is_dir: true }, OpenAs::Open),
            Some(MENU_TERMINAL) => files::terminal(&folder),
            Some(MENU_PROPERTIES) => {
                if files::properties(self.window, &paths).is_err() {
                    self.tell_user("Windows couldn't show the properties");
                }
            }
            Some(MENU_MORE) => match files::more_options(self.window, &paths) {
                Picked::Open => self.go(Place::Folder(folder), None),
                Picked::Rename | Picked::Delete | Picked::Done | Picked::Nothing => {}
            },
            _ => {}
        }
    }

    /// The menu key, or Shift+F10: the chosen file's menu by it, or the folder's.
    fn keyboard_menu(&self) {
        let layout = self.layout();
        let (anchor, rows) = match self.selection() {
            Some(at) => {
                self.reveal_row(at);
                let row = layout.row(at, self.scroll.get());
                ((row.x + 40.0, row.y + row.h), true)
            }
            None => {
                let list = layout.list();
                ((list.x + 40.0, list.y + 8.0), false)
            }
        };
        let scale = self.scale();
        let mut at = POINT { x: (anchor.0 * scale) as i32, y: (anchor.1 * scale) as i32 };
        // SAFETY: plain conversion with a valid point.
        let _ = unsafe { ClientToScreen(self.window, &mut at) };
        if rows {
            self.row_menu(Some(at));
        } else if self.listing() {
            self.folder_menu(Some(at));
        }
    }

    /// For the folder being shown, from its empty space.
    fn folder_menu(&self, at: Option<POINT>) {
        let Some(folder) = self.place.borrow().folder().map(str::to_owned) else {
            let entries = vec![Item::new(MENU_REFRESH, "Refresh").icon(glyph::REFRESH).keys("F5").into()];
            if self.popup(entries, at) == Some(MENU_REFRESH) {
                self.relist();
            }
            return;
        };
        let entries = vec![
            Item::new(MENU_PASTE, "Paste")
                .icon(glyph::PASTE)
                .keys("Ctrl+V")
                .enabled(files::clipboard_has_files())
                .into(),
            Item::new(MENU_NEW_FOLDER, "New folder").icon(glyph::NEW_FOLDER).keys("Ctrl+Shift+N").into(),
            Line::Separator,
            Item::new(MENU_REFRESH, "Refresh").icon(glyph::REFRESH).keys("F5").into(),
            Item::new(MENU_HIDDEN, "Show hidden files").keys("Ctrl+H").checked(self.hidden.get()).into(),
            Line::Separator,
            Item::new(MENU_TERMINAL, "Open in Terminal").icon(glyph::TERMINAL).into(),
            Item::new(MENU_EXPLORER, "Open in Windows Explorer").icon(glyph::EXPLORER).into(),
            Item::new(MENU_PROPERTIES, "Properties").icon(glyph::PROPERTIES).keys("Alt+Enter").into(),
        ];
        match self.popup(entries, at) {
            Some(MENU_PASTE) => drop(self.paste()),
            Some(MENU_NEW_FOLDER) => self.new_folder(),
            Some(MENU_REFRESH) => self.relist(),
            Some(MENU_HIDDEN) => self.toggle_hidden(),
            Some(MENU_TERMINAL) => files::terminal(&folder),
            Some(MENU_EXPLORER) => shell::launch(&Hit { name: String::new(), folder, is_dir: true }, OpenAs::Open),
            Some(MENU_PROPERTIES) => self.properties(),
            _ => {}
        }
    }

    pub fn tray_menu(&self) {
        let mut items =
            vec![(MENU_SHOW, "Open Everywhere".to_owned(), MF_STRING), (MENU_SETTINGS, "Settings".into(), MF_STRING)];
        if updater::installed() {
            let update = match (self.updating.get(), self.update.borrow().as_deref()) {
                (true, Some(version)) => (MENU_UPDATE, format!("Updating to {version}…"), MF_GRAYED),
                (false, Some(version)) => (MENU_UPDATE, format!("Update to {version}"), MF_STRING),
                (_, None) => (MENU_UPDATE, "Check for updates".into(), MF_STRING),
            };
            let auto = if self.auto_update.get() { MF_CHECKED } else { MF_UNCHECKED };
            items.extend([
                (0, String::new(), MF_SEPARATOR),
                update,
                (MENU_AUTO_UPDATE, "Check for updates daily".into(), auto),
            ]);
        }
        items.extend([(0, String::new(), MF_SEPARATOR), (MENU_EXIT, "Exit".into(), MF_STRING)]);
        let items: Vec<_> = items.iter().map(|(id, label, flags)| (*id, label.as_str(), *flags)).collect();
        match self.menu(&items) {
            MENU_SHOW => self.show(),
            MENU_SETTINGS => {
                self.settings.set(true);
                self.show();
            }
            MENU_UPDATE if self.update.borrow().is_some() => self.install_update(),
            MENU_UPDATE => self.check_for_update(true),
            MENU_AUTO_UPDATE => self.toggle_auto_update(),
            // SAFETY: cleanup happens in WM_DESTROY.
            MENU_EXIT => unsafe {
                let _ = DestroyWindow(self.window);
            },
            _ => {}
        }
    }

    fn menu(&self, items: &[(usize, &str, MENU_ITEM_FLAGS)]) -> usize {
        // SAFETY: the menu is destroyed before returning, and AppendMenuW copies the label.
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return 0 };
            for &(id, label, flags) in items {
                let _ = AppendMenuW(menu, flags, id, PCWSTR(wide(label).as_ptr()));
            }
            let mut at = POINT::default();
            let _ = GetCursorPos(&mut at);
            // Without this a tray menu doesn't close when clicking elsewhere.
            let _ = SetForegroundWindow(self.window);
            let flags = TPM_RETURNCMD | TPM_RIGHTBUTTON;
            let chosen = TrackPopupMenu(menu, flags, at.x, at.y, None, self.window, None);
            let _ = DestroyMenu(menu);
            chosen.0 as usize
        }
    }

    pub fn show(&self) {
        // SAFETY: plain window management on our own windows.
        unsafe {
            let command = if IsIconic(self.window).as_bool() { SW_RESTORE } else { SW_SHOW };
            let _ = ShowWindow(self.window, command);
            let _ = SetForegroundWindow(self.window);
            let _ = SetFocus(Some(self.edit));
            SendMessageW(self.edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
        }
        if self.engine.status() != Status::Live {
            self.timer(TIMER_PROGRESS, 500);
        }
        self.timer(TIMER_AGES, 30_000);
        self.refresh();
        self.invalidate();
    }

    pub fn toggle(&self) {
        // SAFETY: plain query.
        if self.visible() && unsafe { GetForegroundWindow() } == self.window {
            self.hide();
        } else {
            self.show();
        }
    }

    /// Goes to the tray, dropping everything that is only needed on screen.
    pub fn hide(&self) {
        // SAFETY: plain window management.
        let _ = unsafe { ShowWindow(self.window, SW_HIDE) };
        self.finish_rename(false, false);
        self.stale.set(true);
        self.picked.set(false);
        self.hover.set(Target::None);
        self.pointed.set(None);
        self.noise.set(false);
        self.settings.set(false);
        self.engine.forget_noise();
        self.wobble.set(0.0);
        self.stop_timer(TIMER_WOBBLE);
        self.stop_timer(TIMER_CHIPS);
        self.chips.set(if self.mode() == Mode::Search { 1.0 } else { 0.0 });
        if self.recent() {
            self.scroll.set(0.0);
            self.scroll_to.set(0.0);
        }
        *self.results.borrow_mut() = Results::default();
        *self.meta.borrow_mut() = HashMap::new();
        // Read again when shown.
        *self.entries.borrow_mut() = Vec::new();
        *self.counts.borrow_mut() = HashMap::new();
        self.marked.borrow_mut().clear();
        if *self.reading.borrow() == Reading::Read {
            *self.reading.borrow_mut() = Reading::Loading;
        }
        *self.renderer.borrow_mut() = None;
        release_memory();
    }

    pub fn shutdown(&self) {
        self.engine.shutdown();
    }

    /// Says so if this copy was just updated, and starts the daily checks.
    pub fn start_updates(&self) {
        if !updater::installed() {
            return;
        }
        let dir = super::data_dir();
        let before = settings::get(&dir, "version");
        if before.as_deref() != Some(updater::CURRENT) {
            if before.is_some() {
                let text = format!("You now have version {}.", updater::CURRENT);
                tray::notify(self.window, "Everywhere was updated", &text, false);
            }
            let _ = settings::set(&dir, "version", updater::CURRENT);
        }
        if self.auto_update.get() {
            self.timer(TIMER_UPDATES, FIRST_UPDATE_CHECK);
        }
    }

    fn toggle_auto_update(&self) {
        let on = !self.auto_update.get();
        self.auto_update.set(on);
        let _ = settings::set(&super::data_dir(), "updates", if on { "on" } else { "off" });
        if on {
            self.timer(TIMER_UPDATES, FIRST_UPDATE_CHECK);
        } else {
            self.stop_timer(TIMER_UPDATES);
        }
    }

    /// On another thread. Daily checks stay quiet unless they find something new.
    fn check_for_update(&self, asked: bool) {
        let (tell, post) = (self.tell.clone(), super::poster(self.window));
        std::thread::spawn(move || {
            updater::tidy();
            let news = match updater::check() {
                Ok(Some(version)) => News::Available { version, asked },
                Ok(None) if asked => News::UpToDate,
                Err(error) if asked => News::Failed(format!("Couldn't check for updates. {error}")),
                _ => return,
            };
            if tell.send(news).is_ok() {
                post(WM_UPDATE);
            }
        });
    }

    fn install_update(&self) {
        let Some(version) = self.update.borrow().clone() else { return };
        if self.updating.replace(true) {
            return;
        }
        self.offering.set(false);
        let text = "It will be back in the tray in a moment.";
        tray::notify(self.window, &format!("Updating to Everywhere {version}"), text, false);
        let (tell, post) = (self.tell.clone(), super::poster(self.window));
        // On success the setup program quits this copy.
        std::thread::spawn(move || {
            if let Err(error) = updater::install(&version)
                && tell.send(News::Failed(format!("Couldn't update to {version}. {error}"))).is_ok()
            {
                post(WM_UPDATE);
            }
        });
    }

    pub fn update_news(&self) {
        while let Ok(news) = self.news.try_recv() {
            match news {
                News::Available { version, asked } => {
                    let already = self.update.replace(Some(version.clone())).as_ref() == Some(&version);
                    if asked || !already {
                        self.offering.set(true);
                        let title = format!("Everywhere {version} is available");
                        tray::notify(self.window, &title, "Click here to update.", false);
                    }
                }
                News::UpToDate => {
                    self.offering.set(false);
                    let text = format!("You have the latest version, {}.", updater::CURRENT);
                    tray::notify(self.window, "Everywhere is up to date", &text, false);
                }
                News::Failed(text) => {
                    self.updating.set(false);
                    self.offering.set(false);
                    tray::notify(self.window, "Everywhere", &text, true);
                }
            }
        }
    }

    pub fn notification_clicked(&self) {
        if self.offering.get() {
            self.install_update();
        }
    }
}

/// "1 item", "3 items".
fn items(count: usize) -> String {
    if count == 1 { "1 item".to_owned() } else { format!("{} items", format::count(count)) }
}

/// Where a typed or given path leads: a folder, or the folder a file is in with it selected.
fn place_of(text: &str) -> Option<(Place, Option<String>)> {
    let path = browse::normalize(&browse::expand(text.trim().trim_matches('"')));
    if !browse::is_absolute(&path) {
        return None;
    }
    if browse::is_folder(&path) {
        return Some((Place::Folder(path), None));
    }
    let folder = browse::parent(&path)?;
    std::fs::symlink_metadata(&path).is_ok().then_some((Place::Folder(folder), Some(path)))
}
