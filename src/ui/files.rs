//! Changing files, and the shell's own menus.
//!
//! Copies, moves, deletes and renames go through `IFileOperation`, so they show Windows' progress
//! and conflict dialogs and can be undone in Explorer. Files on the clipboard are the same
//! `CF_HDROP` Explorer uses, so copying in one and pasting in the other works both ways.

use std::cell::RefCell;

use everywhere::scan::wide;
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::{CF_HDROP, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, Interface, PCSTR, PCWSTR, PSTR, Result, w};

/// Ids the shell's items get in a context menu. Ours stay below.
const FIRST_SHELL: u32 = 1000;
const LAST_SHELL: u32 = 0x7fff;
/// Missing from the bindings; the same bit as `SEE_MASK_UNICODE`.
const CMIC_MASK_UNICODE: u32 = SEE_MASK_UNICODE;

pub enum Op {
    Copy {
        from: Vec<String>,
        to: String,
        /// Paths copied under another name, for copies into the folder they're already in.
        renamed: Vec<(String, String)>,
    },
    Move {
        from: Vec<String>,
        to: String,
    },
    /// To the Recycle Bin.
    Recycle(Vec<String>),
    /// For good, after Windows asks.
    Delete(Vec<String>),
    Rename {
        path: String,
        name: String,
    },
}

/// Runs `op` on its own thread, as Windows may show progress or ask about conflicts, then `done`.
pub fn run(owner: HWND, op: Op, done: impl FnOnce() + Send + 'static) {
    let owner = owner.0 as isize;
    std::thread::spawn(move || {
        // SAFETY: COM is initialized and released on this thread.
        unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            // Windows has already shown what went wrong, or the user cancelled.
            let _ = perform(HWND(owner as *mut _), op);
            if com.is_ok() {
                CoUninitialize();
            }
        }
        done();
    });
}

unsafe fn perform(owner: HWND, op: Op) -> Result<()> {
    // SAFETY: called on a thread with COM initialized; every string outlives its call.
    unsafe {
        let ops: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        ops.SetOwnerWindow(owner)?;
        let undo = FOF_ALLOWUNDO.0;
        let flags = match op {
            Op::Copy { .. } | Op::Move { .. } => undo | FOF_NOCONFIRMMKDIR.0,
            Op::Recycle(_) => undo | FOFX_RECYCLEONDELETE.0,
            Op::Delete(_) => FOF_WANTNUKEWARNING.0,
            Op::Rename { .. } => undo,
        };
        ops.SetOperationFlags(FILEOPERATION_FLAGS(flags))?;
        match op {
            Op::Copy { from, to, renamed } => {
                let to = item(&to)?;
                if !from.is_empty() {
                    ops.CopyItems(&items(&from)?, &to)?;
                }
                // Kept until the operation has run.
                let names: Vec<Vec<u16>> = renamed.iter().map(|(_, name)| wide(name)).collect();
                for ((path, _), name) in renamed.iter().zip(&names) {
                    ops.CopyItem(&item(path)?, &to, PCWSTR(name.as_ptr()), None)?;
                }
                return ops.PerformOperations();
            }
            Op::Move { from, to } => ops.MoveItems(&items(&from)?, &item(&to)?)?,
            Op::Recycle(paths) | Op::Delete(paths) => ops.DeleteItems(&items(&paths)?)?,
            Op::Rename { path, name } => {
                let name = wide(&name);
                ops.RenameItem(&item(&path)?, PCWSTR(name.as_ptr()), None)?;
            }
        }
        ops.PerformOperations()
    }
}

fn item(path: &str) -> Result<IShellItem> {
    let path = wide(path);
    // SAFETY: `path` is NUL-terminated.
    unsafe { SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None) }
}

/// Item lists, freed when dropped.
struct Pidls(Vec<*mut ITEMIDLIST>);

impl Drop for Pidls {
    fn drop(&mut self) {
        for &pidl in &self.0 {
            // SAFETY: each came from SHParseDisplayName.
            unsafe { CoTaskMemFree(Some(pidl as *const _)) };
        }
    }
}

fn items(paths: &[String]) -> Result<IShellItemArray> {
    let mut pidls = Pidls(Vec::with_capacity(paths.len()));
    for path in paths {
        let path = wide(path);
        let mut pidl = std::ptr::null_mut();
        // SAFETY: `path` is NUL-terminated and `pidl` is freed by `pidls`.
        unsafe { SHParseDisplayName(PCWSTR(path.as_ptr()), None, &mut pidl, 0, None)? };
        pidls.0.push(pidl);
    }
    let lists: Vec<*const ITEMIDLIST> = pidls.0.iter().map(|&pidl| pidl as *const _).collect();
    // SAFETY: the lists are alive for the call, which copies them.
    unsafe { SHCreateShellItemArrayFromIDLists(&lists) }
}

/// Puts files on the clipboard for pasting here or in Explorer. `cut` moves them when pasted.
pub fn put_files(owner: HWND, paths: &[String], cut: bool) -> Result<()> {
    let list: Vec<u16> = paths.iter().flat_map(|path| path.encode_utf16().chain([0])).chain([0]).collect();
    let header = size_of::<DROPFILES>();
    // SAFETY: each allocation fits what is written to it, and belongs to the clipboard once set.
    unsafe {
        OpenClipboard(Some(owner))?;
        let result = (|| {
            EmptyClipboard()?;
            let files = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, header + list.len() * 2)?;
            let data = GlobalLock(files).cast::<u8>();
            if data.is_null() {
                return Err(windows::core::Error::from_thread());
            }
            *data.cast::<DROPFILES>() = DROPFILES { pFiles: header as u32, fWide: BOOL(1), ..Default::default() };
            std::ptr::copy_nonoverlapping(list.as_ptr(), data.add(header).cast(), list.len());
            let _ = GlobalUnlock(files);
            SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(files.0)))?;

            let effect = GlobalAlloc(GMEM_MOVEABLE, 4)?;
            let data = GlobalLock(effect).cast::<u32>();
            if !data.is_null() {
                *data = if cut { DROPEFFECT_MOVE.0 } else { DROPEFFECT_COPY.0 };
                let _ = GlobalUnlock(effect);
                SetClipboardData(RegisterClipboardFormatW(w!("Preferred DropEffect")), Some(HANDLE(effect.0)))?;
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

pub fn clipboard_has_files() -> bool {
    // SAFETY: plain query.
    unsafe { IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok() }
}

/// The files on the clipboard, and whether they were cut rather than copied.
pub fn clipboard_files(owner: HWND) -> Option<(Vec<String>, bool)> {
    // SAFETY: the clipboard is closed again before returning; locked memory is unlocked.
    unsafe {
        OpenClipboard(Some(owner)).ok()?;
        let found = (|| {
            let files = GetClipboardData(CF_HDROP.0 as u32).ok()?;
            let paths = dropped_paths(HDROP(files.0));
            let cut =
                GetClipboardData(RegisterClipboardFormatW(w!("Preferred DropEffect"))).ok().is_some_and(|effect| {
                    let memory = windows::Win32::Foundation::HGLOBAL(effect.0);
                    let data = GlobalLock(memory).cast::<u32>();
                    let cut = !data.is_null() && *data & DROPEFFECT_MOVE.0 != 0;
                    let _ = GlobalUnlock(memory);
                    cut
                });
            Some((paths, cut))
        })();
        let _ = CloseClipboard();
        found.filter(|(paths, _)| !paths.is_empty())
    }
}

/// Once files that were cut have been moved, they aren't on the clipboard anymore.
pub fn clear_clipboard(owner: HWND) {
    // SAFETY: opened and closed here.
    unsafe {
        if OpenClipboard(Some(owner)).is_ok() {
            let _ = EmptyClipboard();
            let _ = CloseClipboard();
        }
    }
}

fn dropped_paths(drop: HDROP) -> Vec<String> {
    // SAFETY: `drop` is valid for the duration; buffers are sized as asked.
    unsafe {
        let count = DragQueryFileW(drop, u32::MAX, None);
        (0..count)
            .map(|at| {
                let mut buf = vec![0u16; DragQueryFileW(drop, at, None) as usize + 1];
                let len = DragQueryFileW(drop, at, Some(&mut buf)) as usize;
                String::from_utf16_lossy(&buf[..len])
            })
            .collect()
    }
}

/// What was dropped on the window, and where.
pub fn take_drop(drop: HDROP) -> (Vec<String>, POINT) {
    let paths = dropped_paths(drop);
    let mut at = POINT::default();
    // SAFETY: `drop` comes from WM_DROPFILES and is finished with here.
    unsafe {
        let _ = DragQueryPoint(drop, &mut at);
        DragFinish(drop);
    }
    (paths, at)
}

/// Explorer moves within a drive and copies between drives.
pub fn moves_by_default(from: &[String], to: &str) -> bool {
    let drive = |path: &str| path.get(..2).map(str::to_ascii_lowercase);
    from.iter().all(|path| drive(path).is_some() && drive(path) == drive(to))
}

/// Lets the files be dragged to Explorer, the desktop or another app. Returns once dropped.
pub fn drag_out(paths: &[String]) -> Result<()> {
    let data: IDataObject = {
        let array = items(paths)?;
        // SAFETY: plain COM call.
        unsafe { array.BindToHandler(None, &BHID_DataObject)? }
    };
    let effects = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
    // SAFETY: with no drop source given, the shell supplies one.
    unsafe { SHDoDragDrop(None, &data, None, effects).map(|_| ()) }
}

/// Windows Terminal in `folder`, or PowerShell if it isn't installed.
pub fn terminal(folder: &str) {
    // A trailing backslash would escape the closing quote.
    let folder = if folder.ends_with('\\') { format!("{folder}.") } else { folder.to_owned() };
    std::thread::spawn(move || {
        let (directory, arguments) = (wide(&folder), wide(&format!("-d \"{folder}\"")));
        let start = |file: PCWSTR, parameters: PCWSTR| {
            let mut info = SHELLEXECUTEINFOW {
                cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
                fMask: SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
                lpFile: file,
                lpParameters: parameters,
                lpDirectory: PCWSTR(directory.as_ptr()),
                nShow: SW_SHOWNORMAL.0,
                ..Default::default()
            };
            // SAFETY: every string is alive for the synchronous call.
            unsafe { ShellExecuteExW(&mut info) }
        };
        if start(w!("wt.exe"), PCWSTR(arguments.as_ptr())).is_err() {
            let _ = start(w!("powershell.exe"), PCWSTR::null());
        }
    });
}

thread_local! {
    /// Windows' menu while it is open, as its submenus draw themselves through our window.
    static OPEN_MENU: RefCell<Option<(HMENU, IContextMenu)>> = const { RefCell::new(None) };
}

/// Hands a menu message to Windows' menu, if one is open. Returns `None` if it isn't for it.
pub fn menu_message(message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    if !matches!(message, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR) {
        return None;
    }
    let (popup, menu) = OPEN_MENU.with(|open| open.borrow().clone())?;
    let mut result = LRESULT(0);
    // SAFETY: forwards exactly what Windows passed in.
    unsafe {
        if let Ok(three) = menu.cast::<IContextMenu3>() {
            three.HandleMenuMsg2(message, wparam, lparam, Some(&mut result)).ok()?;
        } else {
            menu.cast::<IContextMenu2>().ok()?.HandleMenuMsg(message, wparam, lparam).ok()?;
        }
    }
    // Newer extensions can still arrive as a submenu opens.
    if message == WM_INITMENUPOPUP {
        dedupe(popup);
    }
    Some(result)
}

/// Windows' own menu for `paths`, at the pointer: what "Show more options" opens. It loads every
/// app's shell extension into this process, where they stay, which is why it isn't the first menu.
pub fn more_options(window: HWND, paths: &[String]) -> Picked {
    let extended = super::pressed(windows::Win32::UI::Input::KeyboardAndMouse::VK_SHIFT);
    let Ok(shell) = shell_menu(paths) else { return Picked::Nothing };
    // Apps' newer extensions are otherwise added once the menu is showing, as Windows 11 adds them
    // to its own menu.
    let flags = CMF_NORMAL | CMF_CANRENAME | CMF_SYNCCASCADEMENU | if extended { CMF_EXTENDEDVERBS } else { 0 };
    // SAFETY: the menu is destroyed before returning.
    unsafe {
        let Ok(popup) = CreatePopupMenu() else { return Picked::Nothing };
        let _ = shell.QueryContextMenu(popup, 0, FIRST_SHELL, LAST_SHELL, flags);
        dedupe(popup);
        OPEN_MENU.with(|open| *open.borrow_mut() = Some((popup, shell.clone())));
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        let chosen = TrackPopupMenuEx(popup, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, at.x, at.y, window, None);
        OPEN_MENU.with(|open| *open.borrow_mut() = None);
        let chosen = chosen.0 as u32;
        let picked = match chosen {
            0 => Picked::Nothing,
            id => match verb(&shell, id - FIRST_SHELL).as_deref() {
                Some("rename") => Picked::Rename,
                Some("delete") => Picked::Delete,
                Some("open" | "explore") if paths.iter().all(|path| super::browse::is_folder(path)) => Picked::Open,
                _ => {
                    let _ = invoke(window, &shell, id - FIRST_SHELL, at);
                    Picked::Done
                }
            },
        };
        let _ = DestroyMenu(popup);
        picked
    }
}

/// What an item says, without its access key or shortcut, so items can be compared.
fn words(popup: HMENU, at: u32) -> (String, bool) {
    let mut buffer = [0u16; 256];
    // SAFETY: the buffer's length is passed with it.
    let length = unsafe { GetMenuStringW(popup, at, Some(&mut buffer), MF_BYPOSITION) }.max(0) as usize;
    let text = String::from_utf16_lossy(&buffer[..length.min(buffer.len())]);
    let text = text.split('\t').next().unwrap_or_default();
    (text.replace('&', "").trim().to_lowercase(), text.contains('&'))
}

/// Apps that register both an older and a newer extension show up twice. The older one stays, as
/// it has an access key and the newer one is what Windows 11 shows in its own menu.
fn dedupe(popup: HMENU) {
    // SAFETY: plain queries, then removing items from our own menu.
    unsafe {
        let count = GetMenuItemCount(Some(popup)).max(0) as u32;
        let items: Vec<(String, bool)> = (0..count).map(|at| words(popup, at)).collect();
        let mut drop = Vec::new();
        for (at, (label, _)) in items.iter().enumerate() {
            // Each label once, from its first item.
            if label.is_empty() || items[..at].iter().any(|(other, _)| other == label) {
                continue;
            }
            let same: Vec<usize> = (at..items.len()).filter(|&other| items[other].0 == *label).collect();
            let keep = same.iter().copied().find(|&other| items[other].1).unwrap_or(at);
            drop.extend(same.into_iter().filter(|&other| other != keep));
        }
        drop.sort_unstable();
        for &at in drop.iter().rev() {
            // Not destroyed, as a submenu may still be the extension's.
            let _ = RemoveMenu(popup, at as u32, MF_BYPOSITION);
        }
    }
}

/// What was picked from a context menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Picked {
    Nothing,
    /// The shell's Rename, which the window does itself.
    Rename,
    /// The shell's Open on folders, which the window does itself.
    Open,
    /// The shell's Delete, done here so the list refreshes straight away.
    Delete,
    /// Something the shell did.
    Done,
}

fn shell_menu(paths: &[String]) -> Result<IContextMenu> {
    let array = items(paths)?;
    // SAFETY: plain COM call.
    unsafe { array.BindToHandler(None, &BHID_SFUIObject) }
}

fn verb(menu: &IContextMenu, offset: u32) -> Option<String> {
    let mut buf = [0u16; 64];
    // SAFETY: GCS_VERBW writes at most `buf.len()` wide characters.
    unsafe {
        menu.GetCommandString(offset as usize, GCS_VERBW, None, PSTR(buf.as_mut_ptr().cast()), buf.len() as u32)
            .ok()?;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]).to_lowercase())
}

unsafe fn invoke(window: HWND, menu: &IContextMenu, offset: u32, at: POINT) -> Result<()> {
    let info = CMINVOKECOMMANDINFOEX {
        cbSize: size_of::<CMINVOKECOMMANDINFOEX>() as u32,
        fMask: CMIC_MASK_UNICODE | CMIC_MASK_PTINVOKE,
        hwnd: window,
        lpVerb: PCSTR(offset as usize as *const u8),
        lpVerbW: PCWSTR(offset as usize as *const u16),
        nShow: SW_SHOWNORMAL.0,
        ptInvoke: at,
        ..Default::default()
    };
    // SAFETY: the EX struct starts with the plain one and says how big it is.
    unsafe { menu.InvokeCommand((&raw const info).cast()) }
}

/// The Properties window for `paths`, as Explorer shows it.
pub fn properties(window: HWND, paths: &[String]) -> Result<()> {
    // SAFETY: plain shell calls; the path is NUL-terminated. Only the Properties window's own pages
    // are loaded, not every app's menu extension.
    unsafe {
        if let [path] = paths {
            let path = wide(path);
            return SHObjectProperties(Some(window), SHOP_FILEPATH, PCWSTR(path.as_ptr()), PCWSTR::null()).ok();
        }
        let data: IDataObject = items(paths)?.BindToHandler(None, &BHID_DataObject)?;
        SHMultiFileProperties(&data, 0)
    }
}
