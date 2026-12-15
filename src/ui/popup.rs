//! Menus drawn in the window's theme, with its colors, fonts and roundness.
//!
//! Shown like Windows' own: `show` holds until something is picked or the menu is dismissed,
//! keeping the window drawing meanwhile. Keys go to the menu while it's open, and clicking
//! anywhere else, or another window coming to the front, closes it.

use std::cell::RefCell;
use std::time::Instant;

use everywhere::scan::wide;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use super::canvas::{Align, Canvas};
use super::layout::Rect;
use super::theme::{Color, Palette, Theme};

/// Around the items, between them and the edge, and each item's and separator's height.
const PAD: f32 = 4.0;
const ROW: f32 = 32.0;
const SEPARATOR: f32 = 9.0;
/// Where labels start with icons beside them, and without.
const ICONS_X: f32 = 40.0;
const TEXT_X: f32 = 14.0;
const MIN_W: f32 = 200.0;
const MAX_W: f32 = 440.0;
/// How long the pointer rests on an item before its submenu opens.
const SUBMENU_MS: u128 = 250;
const TIMER_CHECK: usize = 1;

#[derive(Clone)]
pub enum Entry {
    Item(Item),
    Separator,
}

#[derive(Clone)]
pub struct Item {
    pub id: usize,
    pub label: String,
    pub icon: Option<&'static str>,
    /// The shortcut, shown on the right.
    pub keys: &'static str,
    pub enabled: bool,
    pub checked: bool,
    /// The default, as Explorer shows Open.
    pub strong: bool,
    pub submenu: Vec<Entry>,
}

impl Item {
    pub fn new(id: usize, label: impl Into<String>) -> Self {
        Self {
            id,
            label: label.into(),
            icon: None,
            keys: "",
            enabled: true,
            checked: false,
            strong: false,
            submenu: Vec::new(),
        }
    }

    pub fn icon(self, icon: &'static str) -> Self {
        Self { icon: Some(icon), ..self }
    }

    pub fn keys(self, keys: &'static str) -> Self {
        Self { keys, ..self }
    }

    pub fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }

    pub fn checked(self, checked: bool) -> Self {
        Self { checked, ..self }
    }

    pub fn strong(self) -> Self {
        Self { strong: true, ..self }
    }

    pub fn submenu(self, submenu: Vec<Entry>) -> Self {
        Self { submenu, ..self }
    }
}

impl From<Item> for Entry {
    fn from(item: Item) -> Self {
        Entry::Item(item)
    }
}

struct Fonts {
    label: HFONT,
    strong: HFONT,
    keys: HFONT,
    icon: HFONT,
    arrow: HFONT,
}

impl Fonts {
    fn new(theme: &dyn Theme, scale: f32) -> Self {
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
        let typeface = theme.shape().fonts;
        let icons = "Segoe Fluent Icons";
        Self {
            label: make(typeface.regular, 14.0, 400, CLEARTYPE_QUALITY),
            strong: make(typeface.strong, 14.0, 600, CLEARTYPE_QUALITY),
            keys: make(typeface.regular, 12.5, 400, CLEARTYPE_QUALITY),
            // Color fringes spoil icons.
            icon: make(icons, 16.0, 400, ANTIALIASED_QUALITY),
            arrow: make(icons, 10.0, 400, ANTIALIASED_QUALITY),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        for font in [self.label, self.strong, self.keys, self.icon, self.arrow] {
            // SAFETY: each was made in `new` and is no longer selected anywhere.
            let _ = unsafe { DeleteObject(font.into()) };
        }
    }
}

/// One menu on screen: the first, or a submenu.
struct Level {
    window: HWND,
    entries: Vec<Entry>,
    /// Each entry's place, in DIPs from the menu's corner.
    rows: Vec<Rect>,
    width: f32,
    /// Where labels start.
    text_x: f32,
    /// Where it is on screen, in pixels.
    frame: RECT,
    hover: Option<usize>,
    canvas: Canvas,
}

struct Menu {
    owner: HWND,
    theme: &'static dyn Theme,
    palette: &'static Palette,
    scale: f32,
    fonts: Fonts,
    levels: Vec<Level>,
    /// An item with a submenu the pointer rests on, and since when.
    resting: Option<(usize, usize, Instant)>,
    /// What was picked, or `Some(None)` once dismissed.
    result: Option<Option<usize>>,
}

thread_local! {
    static MENU: RefCell<Option<Menu>> = const { RefCell::new(None) };
}

/// Shows `entries` at `at` on screen, or at the pointer, until one is picked. Returns its id.
pub fn show(
    owner: HWND,
    theme: &'static dyn Theme,
    palette: &'static Palette,
    scale: f32,
    at: Option<POINT>,
    entries: Vec<Entry>,
) -> Option<usize> {
    if entries.is_empty() || MENU.with(|menu| menu.borrow().is_some()) {
        return None;
    }
    let at = at.unwrap_or_else(|| {
        let mut point = POINT::default();
        // SAFETY: valid out-pointer.
        let _ = unsafe { GetCursorPos(&mut point) };
        point
    });
    let fonts = Fonts::new(theme, scale);
    let menu = Menu { owner, theme, palette, scale, fonts, levels: Vec::new(), resting: None, result: None };
    MENU.with(|slot| *slot.borrow_mut() = Some(menu));
    open_level(entries, Placement::Point(at));
    let picked = run();
    // Destroyed after the state is gone, so their last messages find nothing to draw.
    let windows: Vec<HWND> = MENU
        .with(|slot| slot.borrow_mut().take())
        .map(|menu| menu.levels.iter().map(|level| level.window).collect())
        .unwrap_or_default();
    for window in windows.into_iter().rev() {
        // SAFETY: our own windows.
        let _ = unsafe { DestroyWindow(window) };
    }
    picked
}

enum Placement {
    /// The first menu, at the pointer.
    Point(POINT),
    /// A submenu, beside this item of the menu before it, in pixels on screen.
    Beside(RECT),
}

fn with<T>(f: impl FnOnce(&mut Menu) -> T) -> Option<T> {
    MENU.with(|slot| slot.borrow_mut().as_mut().map(f))
}

fn class() -> PCWSTR {
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    REGISTERED.call_once(|| {
        // SAFETY: registers our own class once.
        unsafe {
            let class = WNDCLASSW {
                style: CS_DROPSHADOW,
                lpfnWndProc: Some(popup_proc),
                hInstance: GetModuleHandleW(None).unwrap_or_default().into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: w!("EverywhereMenu"),
                ..Default::default()
            };
            RegisterClassW(&class);
        }
    });
    w!("EverywhereMenu")
}

/// Lays out `entries`, puts a window for them on screen and makes them the deepest level.
fn open_level(entries: Vec<Entry>, placement: Placement) {
    let Some((owner, theme, palette, scale)) = with(|menu| (menu.owner, menu.theme, menu.palette, menu.scale)) else {
        return;
    };
    let Ok(canvas) = Canvas::new(1, scale) else { return };
    // Measured with a one-pixel canvas, then drawn on one as wide as the menu.
    let (width, height, rows, text_x) = with(|menu| {
        let fonts = &menu.fonts;
        let items = entries.iter().filter_map(|entry| match entry {
            Entry::Item(item) => Some(item),
            Entry::Separator => None,
        });
        let iconic = items.clone().any(|item| item.icon.is_some() || item.checked);
        let text_x = if iconic { ICONS_X } else { TEXT_X };
        let measure = |text: &str, font| canvas.measure(&text.encode_utf16().collect::<Vec<_>>(), font);
        let label = items
            .clone()
            .map(|item| measure(&item.label, if item.strong { fonts.strong } else { fonts.label }))
            .fold(0.0, f32::max);
        let keys = items.clone().map(|item| measure(item.keys, fonts.keys)).fold(0.0, f32::max);
        let arrow = if items.clone().any(|item| !item.submenu.is_empty()) { 28.0 } else { 16.0 };
        let keys = if keys > 0.0 { keys + 32.0 } else { 0.0 };
        let width = (PAD + text_x + label + keys + arrow + PAD).clamp(MIN_W, MAX_W);
        let mut y = PAD;
        let rows = entries
            .iter()
            .map(|entry| {
                let h = if matches!(entry, Entry::Separator) { SEPARATOR } else { ROW };
                let row = Rect::new(PAD, y, width - 2.0 * PAD, h);
                y += h;
                row
            })
            .collect::<Vec<_>>();
        (width, y + PAD, rows, text_x)
    })
    .unwrap_or_default();

    let px = |v: f32| (v * scale).ceil() as i32;
    let (w, h) = (px(width), px(height));
    let Ok(canvas) = Canvas::new(w, scale) else { return };
    let anchor = match &placement {
        Placement::Point(at) => RECT { left: at.x, top: at.y, right: at.x, bottom: at.y },
        Placement::Beside(row) => *row,
    };
    let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: plain queries with valid out-pointers.
    let work = unsafe {
        let monitor = MonitorFromPoint(POINT { x: anchor.left, y: anchor.top }, MONITOR_DEFAULTTONEAREST);
        let _ = GetMonitorInfoW(monitor, &mut info);
        info.rcWork
    };
    // Right of the pointer or the item, or left of it if there's no room.
    let overlap = px(PAD);
    let (mut x, mut y) = match placement {
        Placement::Point(at) => (at.x, at.y),
        Placement::Beside(row) => (row.right - overlap, row.top - px(PAD)),
    };
    if x + w > work.right {
        x = match placement {
            Placement::Point(at) => at.x - w,
            Placement::Beside(row) => row.left - w + overlap,
        };
    }
    if y + h > work.bottom {
        y = match placement {
            Placement::Point(at) => at.y - h,
            Placement::Beside(row) => row.bottom + px(PAD) - h,
        };
    }
    let (x, y) = (x.max(work.left), y.max(work.top));

    // SAFETY: our own window, shown without taking the focus from the window it's for.
    let window = unsafe {
        let Ok(window) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class(),
            None,
            WS_POPUP,
            x,
            y,
            w,
            h,
            Some(owner),
            None,
            Some(GetModuleHandleW(None).unwrap_or_default().into()),
            None,
        ) else {
            return;
        };
        frame(window, theme, palette);
        window
    };
    let frame = RECT { left: x, top: y, right: x + w, bottom: y + h };
    with(|menu| {
        menu.levels.push(Level { window, entries, rows, width, text_x, frame, hover: None, canvas });
    });
    // SAFETY: as above.
    unsafe {
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
    }
}

/// Rounded as the theme is, with a border in its colors where Windows draws one.
fn frame(window: HWND, theme: &dyn Theme, palette: &Palette) {
    // DWMWA_WINDOW_CORNER_PREFERENCE and DWMWA_BORDER_COLOR, from Windows 11.
    const CORNERS: i32 = 33;
    const BORDER: i32 = 34;
    let rounding = theme.shape().rounding;
    let corners: u32 = if rounding == 0.0 {
        1
    } else if rounding < 0.5 {
        3
    } else {
        2
    };
    let border = mix(palette.muted, palette.background, 0.6).gdi();
    // SAFETY: each pointer matches the size passed. Older builds reject these, which is harmless.
    unsafe {
        let _ = DwmSetWindowAttribute(
            window,
            windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(CORNERS),
            (&raw const corners).cast(),
            4,
        );
        let _ = DwmSetWindowAttribute(
            window,
            windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(BORDER),
            (&raw const border).cast(),
            4,
        );
    }
}

fn mix(a: Color, b: Color, amount: f32) -> Color {
    let channel = |shift: u32| {
        let (a, b) = (((a.0 >> shift) & 0xff) as f32, ((b.0 >> shift) & 0xff) as f32);
        ((a + (b - a) * amount).round() as u32) << shift
    };
    Color(channel(16) | channel(8) | channel(0))
}

/// Holds until something is picked or the menu is dismissed, handing on what isn't for it.
fn run() -> Option<usize> {
    let root = with(|menu| menu.levels.first().map(|level| level.window)).flatten();
    let root = root?;
    // SAFETY: a timer on our own window; it goes with the window.
    unsafe { SetTimer(Some(root), TIMER_CHECK, 50, None) };
    // SAFETY: plain query.
    let front = unsafe { GetForegroundWindow() };
    let mut message = MSG::default();
    loop {
        if let Some(Some(result)) = with(|menu| menu.result) {
            return result;
        }
        // SAFETY: the usual message loop, with what's for the menu kept from the window.
        unsafe {
            // Another window came to the front, as by clicking it or switching to it.
            if GetForegroundWindow() != front {
                return None;
            }
            let got = GetMessageW(&mut message, None, 0, 0);
            if !got.as_bool() {
                PostQuitMessage(message.wParam.0 as i32);
                return None;
            }
            let at = message.pt;
            match message.message {
                WM_KEYDOWN | WM_SYSKEYDOWN => key(VIRTUAL_KEY(message.wParam.0 as u16)),
                WM_KEYUP | WM_SYSKEYUP | WM_CHAR | WM_SYSCHAR | WM_DEADCHAR | WM_SYSDEADCHAR => {}
                WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {}
                WM_MOUSEMOVE | WM_NCMOUSEMOVE => {
                    point_at(at);
                    if !is_ours(message.hwnd) {
                        DispatchMessageW(&message);
                    }
                }
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_NCLBUTTONDOWN | WM_NCRBUTTONDOWN
                | WM_NCMBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDBLCLK => {
                    // Clicking elsewhere only closes the menu, as Windows' does.
                    find(at)?;
                }
                WM_LBUTTONUP | WM_RBUTTONUP => {
                    if let Some((level, at)) = find(at) {
                        choose(level, at);
                    }
                }
                WM_TIMER if message.hwnd == root => tick(),
                _ => {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
    }
}

fn is_ours(window: HWND) -> bool {
    with(|menu| menu.levels.iter().any(|level| level.window == window)).unwrap_or(false)
}

/// The level and entry at a point on screen.
fn find(at: POINT) -> Option<(usize, Option<usize>)> {
    with(|menu| {
        let scale = menu.scale;
        menu.levels.iter().enumerate().rev().find_map(|(index, level)| {
            let f = level.frame;
            if at.x < f.left || at.x >= f.right || at.y < f.top || at.y >= f.bottom {
                return None;
            }
            let (x, y) = ((at.x - f.left) as f32 / scale, (at.y - f.top) as f32 / scale);
            Some((index, level.rows.iter().position(|row| row.contains(x, y))))
        })
    })
    .flatten()
}

fn enabled(entry: &Entry) -> bool {
    matches!(entry, Entry::Item(item) if item.enabled)
}

/// Highlights what's under the pointer and closes submenus it has moved away from.
fn point_at(at: POINT) {
    let Some((level, entry)) = find(at) else {
        // Off the menus, only the deepest loses its highlight, so the way to it stays lit.
        with(|menu| {
            let last = menu.levels.len() - 1;
            let opened = menu.levels.len() > 1;
            let level = &mut menu.levels[last];
            if level.hover.take().is_some() || opened {
                invalidate(level.window);
            }
            menu.resting = None;
        });
        return;
    };
    let entry = entry.filter(|&at| with(|menu| enabled(&menu.levels[level].entries[at])).unwrap_or(false));
    let changed = with(|menu| {
        let current = &mut menu.levels[level];
        if current.hover == entry {
            return false;
        }
        current.hover = entry;
        invalidate(current.window);
        true
    })
    .unwrap_or(false);
    if !changed {
        return;
    }
    close_below(level);
    with(|menu| {
        let has_submenu = entry
            .is_some_and(|at| matches!(&menu.levels[level].entries[at], Entry::Item(item) if !item.submenu.is_empty()));
        menu.resting = entry.filter(|_| has_submenu).map(|at| (level, at, Instant::now()));
    });
}

/// Closes the submenus opened from `level`.
fn close_below(level: usize) {
    let closed: Vec<HWND> =
        with(|menu| menu.levels.drain(level + 1..).map(|level| level.window).collect()).unwrap_or_default();
    for window in closed {
        // SAFETY: our own window.
        let _ = unsafe { DestroyWindow(window) };
    }
}

/// Opens a submenu the pointer has rested on, and keeps up with the pointer leaving the menu.
fn tick() {
    let mut at = POINT::default();
    // SAFETY: valid out-pointer.
    let _ = unsafe { GetCursorPos(&mut at) };
    if find(at).is_none() {
        point_at(at);
    }
    let due = with(|menu| menu.resting.filter(|(.., since)| since.elapsed().as_millis() >= SUBMENU_MS)).flatten();
    if let Some((level, entry, _)) = due {
        with(|menu| menu.resting = None);
        open_submenu(level, entry, false);
    }
}

/// Opens the submenu of `entry` in `level`, if it has one and it isn't open.
fn open_submenu(level: usize, entry: usize, select_first: bool) -> bool {
    let opened = with(|menu| menu.levels.len() > level + 1).unwrap_or(true);
    if opened {
        return false;
    }
    let found = with(|menu| {
        let current = &menu.levels[level];
        let Entry::Item(item) = &current.entries[entry] else { return None };
        if item.submenu.is_empty() {
            return None;
        }
        let row = current.rows[entry];
        let scale = menu.scale;
        let f = current.frame;
        let place = RECT {
            left: f.left + (row.x * scale) as i32,
            top: f.top + (row.y * scale) as i32,
            right: f.left + ((row.x + row.w) * scale) as i32,
            bottom: f.top + ((row.y + row.h) * scale) as i32,
        };
        Some((item.submenu.clone(), place))
    })
    .flatten();
    let Some((submenu, place)) = found else { return false };
    open_level(submenu, Placement::Beside(place));
    if select_first {
        with(|menu| {
            let deepest = menu.levels.last_mut().unwrap();
            deepest.hover = deepest.entries.iter().position(enabled);
            invalidate(deepest.window);
        });
    }
    true
}

/// Picks `entry` of `level`, or opens its submenu.
fn choose(level: usize, entry: Option<usize>) {
    let Some(entry) = entry else { return };
    let id = with(|menu| match &menu.levels[level].entries[entry] {
        Entry::Item(item) if item.enabled && item.submenu.is_empty() => Some(Some(item.id)),
        Entry::Item(item) if item.enabled => Some(None),
        _ => None,
    })
    .flatten();
    match id {
        Some(Some(id)) => {
            with(|menu| menu.result = Some(Some(id)));
        }
        Some(None) => {
            close_below(level);
            open_submenu(level, entry, false);
        }
        None => {}
    }
}

fn key(key: VIRTUAL_KEY) {
    let Some(deepest) = with(|menu| menu.levels.len() - 1) else { return };
    let step = |forward: bool| {
        with(|menu| {
            let level = &mut menu.levels[deepest];
            let count = level.entries.len();
            let mut at = level.hover.unwrap_or(if forward { count - 1 } else { 0 });
            for _ in 0..count {
                at = if forward { (at + 1) % count } else { (at + count - 1) % count };
                if enabled(&level.entries[at]) {
                    level.hover = Some(at);
                    break;
                }
            }
            invalidate(level.window);
        });
        close_below(deepest);
    };
    match key {
        VK_DOWN => step(true),
        VK_UP => step(false),
        VK_HOME | VK_END => {
            with(|menu| menu.levels[deepest].hover = None);
            step(key == VK_HOME);
        }
        VK_RIGHT => {
            if let Some(at) = with(|menu| menu.levels[deepest].hover).flatten() {
                open_submenu(deepest, at, true);
            }
        }
        VK_LEFT if deepest > 0 => close_below(deepest - 1),
        VK_ESCAPE if deepest > 0 => close_below(deepest - 1),
        VK_ESCAPE | VK_MENU | VK_F10 | VK_APPS => {
            with(|menu| menu.result = Some(None));
        }
        VK_RETURN | VK_SPACE => {
            let at = with(|menu| menu.levels[deepest].hover).flatten();
            if let Some(at) = at
                && !open_submenu(deepest, at, true)
            {
                choose(deepest, Some(at));
            }
        }
        // A letter goes to the next item starting with it.
        _ if (0x30..=0x5a).contains(&key.0) => {
            let letter = char::from(key.0 as u8).to_ascii_lowercase();
            with(|menu| {
                let level = &mut menu.levels[deepest];
                let count = level.entries.len();
                let start = level.hover.map_or(0, |at| at + 1);
                let next = (0..count).map(|offset| (start + offset) % count).find(|&at| match &level.entries[at] {
                    Entry::Item(item) => item.enabled && item.label.to_lowercase().starts_with(letter),
                    Entry::Separator => false,
                });
                if next.is_some() {
                    level.hover = next;
                    invalidate(level.window);
                }
            });
        }
        _ => {}
    }
}

fn invalidate(window: HWND) {
    // SAFETY: plain request.
    let _ = unsafe { InvalidateRect(Some(window), None, false) };
}

extern "system" fn popup_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match message {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            // SAFETY: paired with EndPaint.
            let dc = unsafe { BeginPaint(window, &mut paint) };
            with(|menu| draw(menu, window, dc, paint.rcPaint));
            // SAFETY: as above.
            let _ = unsafe { EndPaint(window, &paint) };
            LRESULT(0)
        }
        // Never takes the focus from the window it's for.
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        // SAFETY: forwards exactly what Windows passed in.
        _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
    }
}

fn draw(menu: &mut Menu, window: HWND, dc: HDC, dirty: RECT) {
    let (palette, fonts, rounding) = (menu.palette, &menu.fonts, menu.theme.shape().rounding);
    let Some(level) = menu.levels.iter_mut().find(|level| level.window == window) else {
        return;
    };
    let (entries, rows, text_x, width, hover) = (&level.entries, &level.rows, level.text_x, level.width, level.hover);
    let height = rows.last().map_or(0.0, |row| row.y + row.h) + PAD;
    let dim = mix(palette.muted, palette.background, 0.5);
    level.canvas.paint(dc, dirty, palette.background, |canvas| {
        for (at, (entry, row)) in entries.iter().zip(rows).enumerate() {
            let item = match entry {
                Entry::Separator => {
                    let line = Rect::new(row.x + 8.0, row.y + row.h / 2.0, row.w - 16.0, 1.0);
                    canvas.fill(line, 0.0, palette.hover, 1.0);
                    continue;
                }
                Entry::Item(item) => item,
            };
            let lit = hover == Some(at);
            let (text, muted) = if !item.enabled {
                (dim, dim)
            } else if lit {
                canvas.fill(*row, 6.0 * rounding, palette.selection, 1.0);
                (palette.on_selection, palette.on_selection)
            } else {
                (palette.text, palette.muted)
            };
            let line = |text: &str| text.encode_utf16().collect::<Vec<_>>();
            let glyph = if item.checked { Some("\u{e73e}") } else { item.icon };
            if let Some(glyph) = glyph {
                let place = Rect::new(row.x + 6.0, row.y, 28.0, row.h);
                canvas.text(&line(glyph), fonts.icon, place, if item.checked { text } else { muted }, Align::Center);
            }
            let font = if item.strong { fonts.strong } else { fonts.label };
            let right = row.x + row.w - if item.submenu.is_empty() { 12.0 } else { 28.0 };
            let label = Rect::new(row.x + text_x - PAD, row.y, right - (row.x + text_x - PAD), row.h);
            canvas.text(&line(&item.label), font, label, text, Align::Left);
            if !item.keys.is_empty() {
                canvas.text(
                    &line(item.keys),
                    fonts.keys,
                    Rect { x: label.x, w: right - label.x, ..label },
                    muted,
                    Align::Right,
                );
            }
            if !item.submenu.is_empty() {
                let arrow = Rect::new(row.x + row.w - 24.0, row.y, 16.0, row.h);
                canvas.text(&line("\u{e76c}"), fonts.arrow, arrow, muted, Align::Center);
            }
        }
        // Square themes get a border drawn here, as Windows only draws one round a rounded window.
        if rounding == 0.0 {
            let edge = palette.muted;
            canvas.fill(Rect::new(0.0, 0.0, width, 1.0), 0.0, edge, 1.0);
            canvas.fill(Rect::new(0.0, height - 1.0, width, 1.0), 0.0, edge, 1.0);
            canvas.fill(Rect::new(0.0, 0.0, 1.0, height), 0.0, edge, 1.0);
            canvas.fill(Rect::new(width - 1.0, 0.0, 1.0, height), 0.0, edge, 1.0);
        }
    });
}
