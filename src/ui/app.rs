//! Window state and what each interaction does.
//!
//! Many Win32 calls re-enter the window procedure, so state lives in individual cells and no borrow
//! is held across such a call.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

use everywhere::engine::{Engine, Event, Status, release_memory};
use everywhere::query::{Category, Query};
use everywhere::scan::wide;
use everywhere::search::Hit;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use super::layout::{EXAMPLES, Layout, ROW, Show, Target};
use super::render::{Renderer, View};
use super::shell::{self, Meta, MetaLoader, OpenAs};
use super::theme::Theme;

pub const TIMER_SCROLL: usize = 1;
pub const TIMER_REFRESH: usize = 2;
pub const TIMER_PROGRESS: usize = 3;

const MENU_OPEN: usize = 1;
const MENU_REVEAL: usize = 2;
const MENU_COPY_PATH: usize = 3;
const MENU_COPY_NAME: usize = 4;
const MENU_SHOW: usize = 5;
const MENU_EXIT: usize = 6;
const META_CACHE: usize = 512;

#[derive(Default)]
struct Results {
    hits: Vec<Hit>,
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
    theme: Cell<Theme>,
    field_brush: Cell<HBRUSH>,
    font: Cell<HFONT>,
    category: Cell<Category>,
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
}

impl App {
    pub fn new(window: HWND, edit: HWND, engine: Arc<Engine>, loader: MetaLoader) -> Self {
        let theme = Theme::system();
        theme.apply_to_frame(window);
        Self {
            window,
            edit,
            engine,
            loader,
            renderer: RefCell::new(None),
            theme: Cell::new(theme),
            // SAFETY: freed when the theme changes.
            field_brush: Cell::new(unsafe { CreateSolidBrush(theme.field.gdi()) }),
            font: Cell::new(HFONT::default()),
            category: Cell::new(Category::All),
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
        Layout { width: client.right as f32 / scale, height: client.bottom as f32 / scale }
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

    fn welcome(&self) -> bool {
        self.category.get() == Category::All && self.text().trim().is_empty()
    }

    pub fn invalidate(&self) {
        // SAFETY: plain request.
        let _ = unsafe { InvalidateRect(Some(self.window), None, false) };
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
        // SAFETY: the old font is freed once the control has the new one.
        unsafe {
            let font = CreateFontW(
                -px(18.0),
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
                w!("Segoe UI"),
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

    pub fn theme_changed(&self) {
        let theme = Theme::system();
        if theme == self.theme.get() {
            return;
        }
        self.theme.set(theme);
        theme.apply_to_frame(self.window);
        // SAFETY: the edit repaints with the new brush before the old one could be used again.
        unsafe {
            let old = self.field_brush.replace(CreateSolidBrush(theme.field.gdi()));
            let _ = DeleteObject(old.into());
            let _ = InvalidateRect(Some(self.edit), None, true);
        }
        self.invalidate();
    }

    pub fn edit_colors(&self, dc: HDC) -> LRESULT {
        let theme = self.theme.get();
        // SAFETY: `dc` comes from WM_CTLCOLOREDIT.
        unsafe {
            SetTextColor(dc, theme.text.gdi());
            SetBkColor(dc, theme.field.gdi());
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
            *renderer = Renderer::new(self.window, self.scale()).ok();
        }
        let Some(active) = renderer.as_mut() else { return };

        let text = self.text();
        let results = self.results.borrow();
        let meta = self.meta.borrow();
        let welcome = self.category.get() == Category::All && text.trim().is_empty();
        let view = View {
            layout,
            theme: self.theme.get(),
            category: self.category.get(),
            hover: self.hover.get(),
            welcome,
            has_text: !text.is_empty(),
            hits: &results.hits,
            query: results.query.as_ref(),
            total: results.total,
            elapsed_ms: results.elapsed_ms,
            selected: self.selected.get(),
            scroll: self.scroll.get(),
            status: self.engine.status(),
            items: self.items.get(),
            meta: &meta,
        };
        if active.paint(self.window, dc, dirty, self.scale(), &view).is_err() {
            // Rebuilt on the next paint.
            *renderer = None;
            return;
        }
        if !welcome {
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
        self.meta.borrow_mut().clear();
        self.scroll.set(0.0);
        self.scroll_to.set(0.0);
        self.selected.set(0);
        self.stale.set(true);
        if self.welcome() {
            *self.results.borrow_mut() = Results::default();
        }
        self.search();
        self.invalidate();
    }

    fn search(&self) {
        self.generation.set(self.engine.search(self.text(), self.category.get()));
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
                    // Restarting the timer on every change would starve it, as changes rarely stop.
                    if !self.refresh_due.replace(true) {
                        self.timer(TIMER_REFRESH, 1000);
                    }
                    self.invalidate();
                }
            }
        }
    }

    fn show_results(&self) {
        let Some(new) = self.engine.take_results() else { return };
        // A refresh waits for the full list, so a scrolled view doesn't jump.
        if new.generation != self.generation.get() || (new.partial && !self.stale.get()) {
            return;
        }
        let layout = self.layout();
        {
            let mut results = self.results.borrow_mut();
            let selected = if self.stale.replace(false) {
                0
            } else {
                // A background refresh must not slide a different file under the selection.
                let previous = results.hits.get(self.selected.get()).map(Hit::path);
                previous.and_then(|path| new.found.hits.iter().position(|h| h.path() == path)).unwrap_or(0)
            };
            self.selected.set(selected);
            *results = Results {
                total: new.found.total,
                hits: new.found.hits,
                query: (!new.query.is_empty()).then_some(new.query),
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
                self.invalidate();
            }
            TIMER_REFRESH => {
                self.stop_timer(id);
                self.refresh_due.set(false);
                if self.visible() && !self.welcome() && !self.stale.get() {
                    self.search();
                }
            }
            TIMER_PROGRESS => {
                let status = self.engine.status();
                let tick = self.progress_ticks.get().wrapping_add(1);
                self.progress_ticks.set(tick);
                if !self.visible() || status == Status::Live {
                    self.stop_timer(id);
                } else if status == Status::Indexing && tick.is_multiple_of(4) && !self.welcome() && !self.stale.get() {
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
        let selected = self.selected.get().saturating_add_signed(amount).min(rows - 1);
        self.selected.set(selected);
        let top = selected as f32 * ROW;
        let lowest = top + ROW - self.layout().list().h;
        let target = self.scroll_to.get().max(lowest).min(top).max(0.0);
        self.scroll.set(target);
        self.scroll_to.set(target);
        self.invalidate();
    }

    fn selected_hit(&self) -> Option<Hit> {
        if self.stale.get() || self.welcome() {
            return None;
        }
        self.results.borrow().hits.get(self.selected.get()).cloned()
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
            VK_ESCAPE if !self.text().is_empty() => self.set_text(""),
            VK_ESCAPE => self.hide(),
            VK_C if ctrl && shift => self.copy(Hit::path),
            VK_BACK if ctrl => self.delete_word(),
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
        let text = self.text();
        let show =
            Show { clear: !text.is_empty(), welcome: self.category.get() == Category::All && text.trim().is_empty() };
        let rows = self.results.borrow().hits.len();
        (self.layout().hit(x, y, rows, self.scroll.get(), show), y)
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
            Target::Chip(_) | Target::Example(_) | Target::Clear => IDC_HAND,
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
            Target::Example(i) => self.set_text(EXAMPLES[i].0),
            Target::Row(row) => {
                self.selected.set(row);
                if double {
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
        self.invalidate();
        // Taken now, as results can refresh while the menu is open.
        let Some(hit) = self.selected_hit() else { return };
        let chosen = self.menu(&[
            (MENU_OPEN, w!("Open\tEnter")),
            (MENU_REVEAL, w!("Show in folder\tCtrl+Enter")),
            (MENU_COPY_PATH, w!("Copy path\tCtrl+Shift+C")),
            (MENU_COPY_NAME, w!("Copy name")),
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
        match self.menu(&[(MENU_SHOW, w!("Open Everywhere")), (MENU_EXIT, w!("Exit"))]) {
            MENU_SHOW => self.show(),
            // SAFETY: cleanup happens in WM_DESTROY.
            MENU_EXIT => unsafe {
                let _ = DestroyWindow(self.window);
            },
            _ => {}
        }
    }

    fn menu(&self, items: &[(usize, PCWSTR)]) -> usize {
        // SAFETY: the menu is destroyed before returning.
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return 0 };
            for &(id, label) in items {
                let _ = AppendMenuW(menu, MF_STRING, id, label);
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
        if !self.welcome() {
            self.search();
        }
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
        *self.results.borrow_mut() = Results::default();
        *self.meta.borrow_mut() = HashMap::new();
        *self.renderer.borrow_mut() = None;
        release_memory();
    }

    pub fn shutdown(&self) {
        self.engine.shutdown();
    }
}
