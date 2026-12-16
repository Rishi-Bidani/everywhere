//! Window creation, message routing and the message loop.

mod app;
mod browse;
mod canvas;
mod files;
mod format;
mod frames;
mod goo;
mod layout;
mod lettering;
mod popup;
mod render;
mod settings;
mod shell;
mod theme;
mod tray;
mod updater;
mod verbs;

use std::cell::{Cell, OnceCell};
use std::path::PathBuf;
use std::rc::Rc;

use everywhere::engine::{Engine, Event};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::System::Threading::{CreateMutexW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, DragAcceptFiles, HDROP, NIN_BALLOONUSERCLICK, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

use app::App;
use browse::Lister;
use shell::MetaLoader;

const CLASS: PCWSTR = w!("EverywhereWindow");
const INSTANCE_LOCK: PCWSTR = w!(r"Local\Everywhere.Instance");
const ICON_RESOURCE: usize = 1;
const HOTKEY: i32 = 1;

const WM_ENGINE_STATUS: u32 = WM_APP + 1;
const WM_ENGINE_CHANGED: u32 = WM_APP + 2;
const WM_ENGINE_RESULTS: u32 = WM_APP + 3;
const WM_META: u32 = WM_APP + 4;
const WM_TRAY: u32 = WM_APP + 5;
/// Sent by a second launch to bring up the running instance.
const WM_SHOW_INSTANCE: u32 = WM_APP + 6;

/// Sent by `everywhere --quit`.
const WM_QUIT_INSTANCE: u32 = WM_APP + 7;
const WM_ENGINE_RECENT: u32 = WM_APP + 8;
/// Something to say about updates, waiting in `App::news`.
const WM_UPDATE: u32 = WM_APP + 9;
/// The lister read a folder.
const WM_LISTED: u32 = WM_APP + 10;
/// A copy, move, delete or rename finished.
const WM_FILES_DONE: u32 = WM_APP + 11;
/// The drives and known folders for the sidebar have been read.
const WM_SIDEBAR: u32 = WM_APP + 12;
/// The screen was redrawn, so an animation can move on.
const WM_FRAME: u32 = WM_APP + 13;
/// Says a second launch wants a folder opened, in `COPYDATASTRUCT::dwData`.
const OPEN_PATH: usize = 0x4556_5759;

thread_local! {
    static APP: OnceCell<Rc<App>> = const { OnceCell::new() };
    static TASKBAR_CREATED: OnceCell<u32> = const { OnceCell::new() };
    /// A key was handled, so the character it makes shouldn't reach the edit control.
    static SWALLOW_CHAR: Cell<bool> = const { Cell::new(false) };
}

fn app() -> Option<Rc<App>> {
    APP.try_with(|app| app.get().cloned()).ok().flatten()
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from);
    base.join("Everywhere")
}

/// A sender that is safe to use from other threads.
fn poster(window: HWND) -> impl Fn(u32) + Send + Sync + Copy + 'static {
    let window = window.0 as isize;
    // SAFETY: posting to a destroyed window just fails.
    move |message| unsafe {
        let _ = PostMessageW(Some(HWND(window as *mut _)), message, WPARAM(0), LPARAM(0));
    }
}

pub fn quit_running() -> Result<()> {
    // SAFETY: only posts a message to our own window class.
    unsafe {
        match FindWindowW(CLASS, None) {
            Ok(window) => PostMessageW(Some(window), WM_QUIT_INSTANCE, WPARAM(0), LPARAM(0)),
            // Nothing is running.
            Err(_) => Ok(()),
        }
    }
}

/// True until the running instance's process has fully exited.
pub fn is_running() -> bool {
    // SAFETY: the handle is closed straight away.
    unsafe {
        match OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, INSTANCE_LOCK) {
            Ok(lock) => {
                let _ = CloseHandle(lock);
                true
            }
            Err(_) => false,
        }
    }
}

/// `open` is a folder to show, or a file to show in its folder.
pub fn run(hidden: bool, open: Option<String>) -> Result<()> {
    // SAFETY: standard window setup, all on this thread.
    unsafe {
        let _instance_lock = CreateMutexW(None, false, INSTANCE_LOCK)?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // A startup entry firing twice shouldn't pop the window up.
            if !hidden && let Ok(existing) = FindWindowW(CLASS, None) {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                match open {
                    Some(path) => {
                        let text: Vec<u16> = path.encode_utf16().collect();
                        let data = COPYDATASTRUCT {
                            dwData: OPEN_PATH,
                            cbData: (text.len() * 2) as u32,
                            lpData: text.as_ptr() as *mut _,
                        };
                        let data = LPARAM(&raw const data as isize);
                        SendMessageW(existing, WM_COPYDATA, Some(WPARAM(0)), Some(data));
                    }
                    None => PostMessageW(Some(existing), WM_SHOW_INSTANCE, WPARAM(0), LPARAM(0))?,
                }
            }
            return Ok(());
        }
        // For the clipboard, dragging and the shell's menus.
        OleInitialize(None)?;

        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        let icon = LoadIconW(Some(instance), PCWSTR(ICON_RESOURCE as *const u16))?;
        let class = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(window_proc),
            hInstance: instance,
            hIcon: icon,
            lpszClassName: CLASS,
            ..Default::default()
        };
        if RegisterClassExW(&class) == 0 {
            return Err(windows::core::Error::from_thread());
        }

        let scale = GetDpiForSystem() as f32 / 96.0;
        let (screen_w, screen_h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        // Wide enough for the sidebar.
        let (width, height) = (((1040.0 * scale) as i32).min(screen_w), ((720.0 * scale) as i32).min(screen_h));
        let window = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            CLASS,
            w!("Everywhere"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            (screen_w - width) / 2,
            (screen_h - height) / 3,
            width,
            height,
            None,
            None,
            Some(instance),
            None,
        )?;
        let edit = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("EDIT"),
            None,
            WS_CHILD | WS_VISIBLE | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            0,
            0,
            0,
            0,
            Some(window),
            None,
            Some(instance),
            None,
        )?;
        let cue = w!("Search files and folders");
        SendMessageW(edit, EM_SETCUEBANNER, Some(WPARAM(1)), Some(LPARAM(cue.0 as isize)));
        SetWindowSubclass(edit, Some(edit_proc), 1, 0).ok()?;
        let renamer = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("EDIT"),
            None,
            WS_CHILD | WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            0,
            0,
            0,
            0,
            Some(window),
            None,
            Some(instance),
            None,
        )?;
        SetWindowSubclass(renamer, Some(rename_proc), 2, 0).ok()?;
        DragAcceptFiles(window, true);

        let post = poster(window);
        let engine = Engine::start(data_dir().join("index.bin"), move |event| {
            post(match event {
                Event::Status => WM_ENGINE_STATUS,
                Event::Changed => WM_ENGINE_CHANGED,
                Event::Recent => WM_ENGINE_RECENT,
                Event::Results => WM_ENGINE_RESULTS,
            })
        });
        let loader = MetaLoader::start(move || post(WM_META));
        let counter = engine.clone();
        let lister = Lister::start(move |folder| counter.subfolder_counts(folder), move || post(WM_LISTED));
        let state = Rc::new(App::new(window, edit, renamer, engine, loader, lister));
        APP.with(|cell| cell.set(state.clone()).ok());
        TASKBAR_CREATED.with(|cell| cell.set(RegisterWindowMessageW(w!("TaskbarCreated"))).ok());

        state.resized();
        state.read_sidebar();
        tray::add(window, icon, WM_TRAY);
        state.start_updates();
        // Another app may own the shortcut; the tray and a relaunch still open the window.
        let _ = RegisterHotKey(Some(window), HOTKEY, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, VK_SPACE.0 as u32);
        if !hidden {
            state.show();
        }
        if let Some(path) = open {
            state.open_path(&path);
        }

        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    Ok(())
}

fn point(lparam: LPARAM) -> (i32, i32) {
    (lparam.0 as i16 as i32, (lparam.0 >> 16) as i16 as i32)
}

fn pressed(key: VIRTUAL_KEY) -> bool {
    // SAFETY: plain query.
    unsafe { GetKeyState(key.0 as i32) < 0 }
}

extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let default = || {
        // SAFETY: forwards exactly what Windows passed in.
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    };
    if message == WM_GETMINMAXINFO {
        // SAFETY: lParam is a MINMAXINFO for this message.
        unsafe {
            let scale = GetDpiForWindow(window).max(96) as i32;
            (*(lparam.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x: 730 * scale / 96, y: 520 * scale / 96 };
        }
        return LRESULT(0);
    }
    // Windows' own menu draws its submenus through us while it is open.
    if let Some(result) = files::menu_message(message, wparam, lparam) {
        return result;
    }
    let Some(app) = app() else { return default() };
    if window != app.window {
        return default();
    }

    match message {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            // SAFETY: BeginPaint and EndPaint are paired.
            unsafe {
                let dc = BeginPaint(window, &mut paint);
                app.paint(dc, paint.rcPaint);
                let _ = EndPaint(window, &paint);
            }
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_SIZE if wparam.0 as u32 != SIZE_MINIMIZED => app.resized(),
        WM_DPICHANGED => {
            // SAFETY: lParam is the suggested RECT for this message.
            unsafe {
                let r = *(lparam.0 as *const RECT);
                let flags = SWP_NOZORDER | SWP_NOACTIVATE;
                let _ = SetWindowPos(window, None, r.left, r.top, r.right - r.left, r.bottom - r.top, flags);
            }
            app.resized();
        }
        WM_SETFOCUS => {
            // SAFETY: plain focus change.
            let _ = unsafe { SetFocus(Some(app.edit)) };
        }
        WM_COMMAND if (wparam.0 >> 16) as u32 == EN_CHANGE && lparam.0 == app.edit.0 as isize => app.query_changed(),
        WM_CTLCOLOREDIT => return app.edit_colors(HDC(wparam.0 as *mut _)),
        WM_SETTINGCHANGE => {
            app.system_theme_changed();
            return default();
        }
        WM_MOUSEMOVE => {
            let (x, y) = point(lparam);
            app.mouse_move(x, y);
        }
        WM_MOUSELEAVE => app.mouse_leave(),
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = point(lparam);
            app.mouse_down(x, y, message == WM_LBUTTONDBLCLK);
        }
        WM_LBUTTONUP => app.mouse_up(),
        WM_RBUTTONUP => {
            let (x, y) = point(lparam);
            app.right_click(x, y);
        }
        WM_MOUSEWHEEL => app.wheel((wparam.0 >> 16) as i16),
        WM_TIMER => app.on_timer(wparam.0),
        WM_HOTKEY => app.toggle(),
        WM_ENGINE_STATUS => app.engine_event(Event::Status),
        WM_ENGINE_CHANGED => app.engine_event(Event::Changed),
        WM_ENGINE_RESULTS => app.engine_event(Event::Results),
        WM_ENGINE_RECENT => app.engine_event(Event::Recent),
        WM_META => app.meta_loaded(),
        WM_LISTED => app.listed(),
        WM_FILES_DONE => app.files_done(),
        WM_SIDEBAR => app.sidebar_read(),
        WM_FRAME => app.frame(),
        // A drive came or went.
        WM_DEVICECHANGE if matches!(wparam.0, 0x8000 | 0x8004) => app.read_sidebar(),
        WM_DROPFILES => app.dropped(HDROP(wparam.0 as *mut _)),
        WM_APPCOMMAND => {
            let command = (lparam.0 as u32 >> 16) & 0x0fff;
            if app.app_command(command) {
                return LRESULT(1);
            }
            return default();
        }
        WM_COPYDATA => {
            // SAFETY: lParam is a COPYDATASTRUCT for this message, valid while it is handled.
            let data = unsafe { &*(lparam.0 as *const COPYDATASTRUCT) };
            if data.dwData != OPEN_PATH || data.lpData.is_null() {
                return LRESULT(0);
            }
            // SAFETY: the sender put that many bytes of UTF-16 there.
            let text = unsafe { std::slice::from_raw_parts(data.lpData as *const u16, data.cbData as usize / 2) };
            app.show();
            app.open_path(&String::from_utf16_lossy(text));
            return LRESULT(1);
        }
        WM_UPDATE => app.update_news(),
        WM_SHOW_INSTANCE => app.show(),
        WM_TRAY => match lparam.0 as u32 {
            WM_LBUTTONUP => app.show(),
            WM_RBUTTONUP => app.tray_menu(),
            NIN_BALLOONUSERCLICK => app.notification_clicked(),
            _ => {}
        },
        WM_CLOSE => app.hide(),
        WM_QUIT_INSTANCE => {
            // SAFETY: cleanup happens in WM_DESTROY.
            let _ = unsafe { DestroyWindow(window) };
        }
        WM_ENDSESSION if wparam.0 != 0 => app.shutdown(),
        WM_DESTROY => {
            tray::remove(window);
            app.shutdown();
            // SAFETY: ends the message loop.
            unsafe { PostQuitMessage(0) };
        }
        _ if TASKBAR_CREATED.with(|id| id.get() == Some(&message)) => {
            // Explorer restarted and lost the icon.
            // SAFETY: loads our own resource.
            unsafe {
                if let Ok(module) = GetModuleHandleW(None)
                    && let Ok(icon) = LoadIconW(Some(module.into()), PCWSTR(ICON_RESOURCE as *const u16))
                {
                    tray::add(window, icon, WM_TRAY);
                }
            }
        }
        _ => return default(),
    }
    LRESULT(0)
}

extern "system" fn edit_proc(
    edit: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if let Some(app) = app() {
        match message {
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                let key = VIRTUAL_KEY(wparam.0 as u16);
                let alt = message == WM_SYSKEYDOWN;
                if app.key(key, pressed(VK_CONTROL), pressed(VK_SHIFT), alt) {
                    SWALLOW_CHAR.with(|swallow| swallow.set(true));
                    return LRESULT(0);
                }
            }
            WM_KEYUP | WM_SYSKEYUP => SWALLOW_CHAR.with(|swallow| swallow.set(false)),
            // The menu key and Shift+F10 open the files' menu, not the box's.
            WM_CONTEXTMENU if lparam.0 == -1 => return LRESULT(0),
            WM_CHAR | WM_SYSCHAR if SWALLOW_CHAR.with(|swallow| swallow.replace(false)) => return LRESULT(0),
            // The characters that follow handled keys: they would beep, insert DEL or copy the text.
            WM_CHAR => match wparam.0 {
                0x09 | 0x0a | 0x0d | 0x1b | 0x7f => return LRESULT(0),
                0x03 if pressed(VK_SHIFT) => return LRESULT(0),
                // Ctrl+H types a backspace.
                0x08 if pressed(VK_CONTROL) => return LRESULT(0),
                _ => {}
            },
            WM_MOUSEWHEEL => {
                app.wheel((wparam.0 >> 16) as i16);
                return LRESULT(0);
            }
            _ => {}
        }
    }
    // SAFETY: forwards exactly what Windows passed in.
    unsafe { DefSubclassProc(edit, message, wparam, lparam) }
}

/// The box that renames a file in place. Enter or clicking away keeps the new name, Escape doesn't.
extern "system" fn rename_proc(
    edit: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    if let Some(app) = app() {
        match message {
            WM_KEYDOWN if wparam.0 as u16 == VK_RETURN.0 => {
                app.finish_rename(true, true);
                return LRESULT(0);
            }
            WM_KEYDOWN if wparam.0 as u16 == VK_ESCAPE.0 => {
                app.finish_rename(false, true);
                return LRESULT(0);
            }
            // Would beep.
            WM_CHAR if matches!(wparam.0, 0x0d | 0x1b) => return LRESULT(0),
            // Focus is already on its way elsewhere.
            WM_KILLFOCUS => app.finish_rename(true, false),
            _ => {}
        }
    }
    // SAFETY: forwards exactly what Windows passed in.
    unsafe { DefSubclassProc(edit, message, wparam, lparam) }
}
