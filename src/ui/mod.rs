//! Window creation, message routing and the message loop.

mod app;
mod canvas;
mod format;
mod goo;
mod layout;
mod lettering;
mod render;
mod settings;
mod shell;
mod theme;
mod tray;
mod updater;

use std::cell::OnceCell;
use std::path::PathBuf;
use std::rc::Rc;

use everywhere::engine::{Engine, Event};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{CreateMutexW, OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DefSubclassProc, NIN_BALLOONUSERCLICK, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

use app::App;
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

thread_local! {
    static APP: OnceCell<Rc<App>> = const { OnceCell::new() };
    static TASKBAR_CREATED: OnceCell<u32> = const { OnceCell::new() };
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

pub fn run(hidden: bool) -> Result<()> {
    // SAFETY: standard window setup, all on this thread.
    unsafe {
        let _instance_lock = CreateMutexW(None, false, INSTANCE_LOCK)?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // A startup entry firing twice shouldn't pop the window up.
            if !hidden && let Ok(existing) = FindWindowW(CLASS, None) {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                PostMessageW(Some(existing), WM_SHOW_INSTANCE, WPARAM(0), LPARAM(0))?;
            }
            return Ok(());
        }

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
        let (width, height) = (((900.0 * scale) as i32).min(screen_w), ((720.0 * scale) as i32).min(screen_h));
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
        let state = Rc::new(App::new(window, edit, engine, loader));
        APP.with(|cell| cell.set(state.clone()).ok());
        TASKBAR_CREATED.with(|cell| cell.set(RegisterWindowMessageW(w!("TaskbarCreated"))).ok());

        state.resized();
        tray::add(window, icon, WM_TRAY);
        state.start_updates();
        // Another app may own the shortcut; the tray and a relaunch still open the window.
        let _ = RegisterHotKey(Some(window), HOTKEY, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, VK_SPACE.0 as u32);
        if !hidden {
            state.show();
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
            WM_KEYDOWN => {
                let key = VIRTUAL_KEY(wparam.0 as u16);
                if app.key(key, pressed(VK_CONTROL), pressed(VK_SHIFT)) {
                    return LRESULT(0);
                }
            }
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
