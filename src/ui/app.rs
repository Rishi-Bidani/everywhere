//! Window state and what each interaction does.
//!
//! Many Win32 calls re-enter the window procedure, so state lives in individual cells and no borrow
//! is held across such a call.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use everywhere::engine::{Engine, Event, Status, release_memory};
use everywhere::query::{Category, Query};
use everywhere::scan::wide;
use everywhere::search::Hit;
use everywhere::sort::{Order, Sort};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, PCWSTR};

use super::layout::{FOOTER, Layout, ROW, Target};
use super::render::{Renderer, View};
use super::shell::{self, Meta, MetaLoader, OpenAs};
use super::theme::{self, Palette, THEMES, Theme};
use super::{WM_UPDATE, settings, tray, updater};

pub const TIMER_SCROLL: usize = 1;
pub const TIMER_REFRESH: usize = 2;
pub const TIMER_PROGRESS: usize = 3;
pub const TIMER_WOBBLE: usize = 4;
pub const TIMER_AGES: usize = 5;
pub const TIMER_UPDATES: usize = 6;
pub const TIMER_SORTING: usize = 7;

const MENU_OPEN: usize = 1;
const MENU_REVEAL: usize = 2;
const MENU_COPY_PATH: usize = 3;
const MENU_COPY_NAME: usize = 4;
const MENU_SHOW: usize = 5;
const MENU_EXIT: usize = 6;
const MENU_SETTINGS: usize = 7;
const MENU_UPDATE: usize = 8;
const MENU_AUTO_UPDATE: usize = 9;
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
}

impl App {
    pub fn new(window: HWND, edit: HWND, engine: Arc<Engine>, loader: MetaLoader) -> Self {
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
        Layout { width, height, recent: self.recent() && !settings, settings, shape: self.theme.get().shape() }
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

    /// With no text, the list is of recent changes.
    fn recent(&self) -> bool {
        self.text().trim().is_empty()
    }

    fn selection(&self) -> Option<usize> {
        (self.picked.get() || !self.recent()).then_some(self.selected.get())
    }

    /// Recent changes hold still while they are being pointed at or scrolled through.
    fn held(&self) -> bool {
        let over = matches!(self.hover.get(), Target::Row(_) | Target::Scrollbar);
        let moving = self.pointed.get().is_some_and(|(when, ..)| when.elapsed() < POINTING);
        let pointing = self.dragging.get() || (over && moving);
        self.recent() && (pointing || self.scroll.get() > 0.0)
    }

    fn start_wobble(&self) {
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
        let wobbles = self.theme.get().shape().wobbles;
        if wobbles && asked.is_ok() && animated.as_bool() && self.visible() && self.wobble.get() == 0.0 {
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
            let _ = SetWindowPos(self.edit, None, px(r.x), px(r.y), px(r.w), px(r.h), SWP_NOZORDER | SWP_NOACTIVATE);
        }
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
            scroll: self.scroll.get(),
            status: self.engine.status(),
            sorting: self.engine.sorting(),
            items: self.items.get(),
            meta: &meta,
        };
        if active.paint(self.window, dc, dirty, self.scale(), &view).is_err() {
            // Rebuilt on the next paint.
            *renderer = None;
            return;
        }
        // Recent changes arrive with theirs.
        if !layout.recent {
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
        self.meta.borrow_mut().clear();
        self.scroll.set(0.0);
        self.scroll_to.set(0.0);
        self.selected.set(0);
        self.picked.set(false);
        self.stale.set(true);
        // Recent changes and matches never stand in for each other.
        if self.recent() || self.results.borrow().changed.is_some() {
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
        self.generation.set(self.engine.search(text, category, self.noise.get(), sort));
    }

    /// Sorts by `by`, or reverses it if it already is, or goes back to the best matches.
    fn set_sort(&self, by: Order) {
        let sort = if by == Order::Best { Sort::default() } else { self.sort.get().then(by) };
        self.sort.set(sort);
        // Still used for now if it can't be saved.
        let _ = settings::set(&super::data_dir(), "sort", &sort.id());
        if self.recent() {
            self.invalidate();
        } else {
            self.query_changed();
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
                    // The recent list says for itself when it changes.
                    if !self.recent() {
                        self.schedule_refresh();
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
        if new.generation != self.generation.get() || (new.partial && !self.stale.get()) {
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
                    meta.insert(item.hit.path(), Some(Meta { size: item.size, modified: item.modified }));
                    changed.push(item.changed);
                    hits.push(item.hit);
                }
                (hits, changed.len(), Some(changed))
            }
            None => (new.found.hits, new.found.total, None),
        };
        {
            let mut results = self.results.borrow_mut();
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
            *results = Results {
                total,
                query: (changed.is_none() && !new.query.is_empty()).then_some(new.query),
                hits,
                changed,
                elapsed_ms: new.elapsed.as_secs_f32() * 1000.0,
            };
            let max = layout.max_scroll(results.hits.len());
            self.scroll.set(self.scroll.get().min(max));
            self.scroll_to.set(self.scroll_to.get().min(max));
        }
        self.invalidate();
    }

    pub fn on_timer(&self, id: usize) {
        match id {
            TIMER_SCROLL => {
                let (at, to) = (self.scroll.get(), self.scroll_to.get());
                if (to - at).abs() < 0.5 {
                    self.scroll.set(to);
                    self.stop_timer(id);
                } else {
                    self.scroll.set(at + (to - at) * 0.4);
                }
                let top = self.layout().list().y;
                self.invalidate_rows(top..f32::MAX);
            }
            TIMER_REFRESH => {
                if self.visible() && self.held() {
                    // Tried again at the next tick.
                    self.invalidate();
                    return;
                }
                self.stop_timer(id);
                self.refresh_due.set(false);
                if self.visible() && !self.stale.get() {
                    self.search();
                }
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
                } else if status == Status::Indexing && tick.is_multiple_of(4) && !self.recent() && !self.stale.get() {
                    self.search();
                }
                self.invalidate();
            }
            _ => {}
        }
    }

    fn scroll_by(&self, amount: f32) {
        let max = self.layout().max_scroll(self.results.borrow().hits.len());
        self.scroll_to.set((self.scroll_to.get() + amount).clamp(0.0, max));
        self.timer(TIMER_SCROLL, 10);
    }

    pub fn wheel(&self, delta: i16) {
        self.scroll_by(-(delta as f32) / 120.0 * ROW * 2.0);
    }

    fn move_selection(&self, amount: isize) {
        let rows = self.results.borrow().hits.len();
        if rows == 0 {
            return;
        }
        let selected = match self.selection() {
            Some(at) => at.saturating_add_signed(amount).min(rows - 1),
            None => 0,
        };
        self.selected.set(selected);
        self.picked.set(true);
        let top = selected as f32 * ROW;
        let lowest = top + ROW - self.layout().list().h;
        let target = self.scroll_to.get().max(lowest).min(top).max(0.0);
        self.scroll.set(target);
        self.scroll_to.set(target);
        self.invalidate();
    }

    fn selected_hit(&self) -> Option<Hit> {
        if self.stale.get() {
            return None;
        }
        self.results.borrow().hits.get(self.selection()?).cloned()
    }

    fn open(&self, action: OpenAs) {
        let Some(hit) = self.selected_hit() else { return };
        let action = if action == OpenAs::Open { shell::safe_action(&hit) } else { action };
        shell::launch(&hit, action);
    }

    fn copy(&self, text: impl FnOnce(&Hit) -> String) {
        if let Some(hit) = self.selected_hit() {
            // Only fails if another app is holding the clipboard.
            let _ = shell::copy_text(self.window, &text(&hit));
        }
    }

    fn set_category(&self, category: Category) {
        self.category.set(category);
        self.query_changed();
    }

    fn toggle_settings(&self) {
        self.settings.set(!self.settings.get());
        self.hover.set(Target::None);
        self.invalidate();
    }

    fn toggle_noise(&self) {
        self.noise.set(!self.noise.get());
        self.query_changed();
    }

    /// Returns true if the key was handled and the edit control should not see it.
    pub fn key(&self, key: VIRTUAL_KEY, ctrl: bool, shift: bool) -> bool {
        let page = ((self.layout().list().h / ROW) as isize).max(1);
        match key {
            VK_DOWN => self.move_selection(1),
            VK_UP => self.move_selection(-1),
            VK_NEXT => self.move_selection(page),
            VK_PRIOR => self.move_selection(-page),
            VK_RETURN if ctrl => self.open(OpenAs::Reveal),
            VK_RETURN => self.open(OpenAs::Open),
            VK_ESCAPE if self.settings.get() => self.toggle_settings(),
            VK_ESCAPE if !self.text().is_empty() => self.set_text(""),
            VK_OEM_COMMA if ctrl => self.toggle_settings(),
            VK_ESCAPE => self.hide(),
            VK_C if ctrl && shift => self.copy(Hit::path),
            VK_BACK if ctrl => self.delete_word(),
            VK_H if ctrl && self.recent() => self.toggle_noise(),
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

    fn target(&self, x: i32, y: i32) -> (Target, f32) {
        let scale = self.scale();
        let (x, y) = (x as f32 / scale, y as f32 / scale);
        let clear = !self.text().is_empty();
        let rows = self.results.borrow().hits.len();
        (self.layout().hit(x, y, rows, self.scroll.get(), clear, THEMES.len()), y)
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
            Target::Chip(_) | Target::Noise | Target::Clear | Target::Gear | Target::Theme(_) | Target::Sort(_) => {
                IDC_HAND
            }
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
        let (target, y) = self.target(x, y);
        match target {
            Target::Chip(category) => self.set_category(category),
            Target::Clear => self.set_text(""),
            Target::Noise => self.toggle_noise(),
            Target::Gear => self.toggle_settings(),
            Target::Theme(at) => self.set_theme(THEMES[at]),
            Target::Sort(by) => self.set_sort(by),
            Target::Row(row) => {
                self.selected.set(row);
                self.picked.set(true);
                let path = self.results.borrow().hits.get(row).map(Hit::path);
                // A refresh between the two clicks can put another file there.
                if self.pressed.replace(path.clone()) == path && double {
                    self.open(OpenAs::Open);
                }
                self.invalidate();
            }
            Target::Scrollbar => {
                self.dragging.set(true);
                // SAFETY: released on button up.
                unsafe { SetCapture(self.window) };
                self.drag_to(y);
            }
            Target::None => {}
        }
        // SAFETY: plain focus change.
        let _ = unsafe { SetFocus(Some(self.edit)) };
    }

    pub fn mouse_up(&self) {
        if self.dragging.replace(false) {
            // SAFETY: we hold the capture.
            let _ = unsafe { ReleaseCapture() };
        }
    }

    pub fn right_click(&self, x: i32, y: i32) {
        let (Target::Row(row), _) = self.target(x, y) else { return };
        self.selected.set(row);
        self.picked.set(true);
        self.invalidate();
        // Taken now, as results can refresh while the menu is open.
        let Some(hit) = self.selected_hit() else { return };
        let chosen = self.menu(&[
            (MENU_OPEN, "Open\tEnter", MF_STRING),
            (MENU_REVEAL, "Show in folder\tCtrl+Enter", MF_STRING),
            (MENU_COPY_PATH, "Copy path\tCtrl+Shift+C", MF_STRING),
            (MENU_COPY_NAME, "Copy name", MF_STRING),
        ]);
        match chosen {
            MENU_OPEN => shell::launch(&hit, shell::safe_action(&hit)),
            MENU_REVEAL => shell::launch(&hit, OpenAs::Reveal),
            MENU_COPY_PATH => drop(shell::copy_text(self.window, &hit.path())),
            MENU_COPY_NAME => drop(shell::copy_text(self.window, &hit.name)),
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
        self.search();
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
        self.stale.set(true);
        self.picked.set(false);
        self.hover.set(Target::None);
        self.pointed.set(None);
        self.noise.set(false);
        self.settings.set(false);
        self.engine.forget_noise();
        self.wobble.set(0.0);
        self.stop_timer(TIMER_WOBBLE);
        if self.recent() {
            self.scroll.set(0.0);
            self.scroll_to.set(0.0);
        }
        *self.results.borrow_mut() = Results::default();
        *self.meta.borrow_mut() = HashMap::new();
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
