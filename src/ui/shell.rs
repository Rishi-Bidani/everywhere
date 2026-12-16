//! Everything that talks to the Windows shell: opening, revealing, clipboard and metadata.

use std::collections::HashMap;
use std::os::windows::fs::MetadataExt;
use std::sync::{Arc, Condvar, Mutex};

use everywhere::scan::wide;
use everywhere::search::Hit;
use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::System::Com::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::CF_UNICODETEXT;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{PCWSTR, Result, w};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenAs {
    Open,
    Reveal,
}

/// What opening this result should really do.
///
/// ShellExecute guesses at ambiguous paths: `setup` can run `setup.exe`, and trailing dots or spaces
/// are stripped. Such files are revealed, so the thing launched is always the thing that was shown.
pub fn safe_action(hit: &Hit) -> OpenAs {
    let ambiguous = !hit.name.contains('.') || hit.name.ends_with(['.', ' ']);
    if !hit.is_dir && ambiguous { OpenAs::Reveal } else { OpenAs::Open }
}

/// Runs on its own thread, as the shell can block for seconds.
pub fn launch(hit: &Hit, action: OpenAs) {
    let mut path = hit.path();
    if hit.is_dir && action == OpenAs::Open && !path.ends_with('\\') {
        // The slash stops `tools` from resolving to `tools.exe`.
        path.push('\\');
    }
    std::thread::spawn(move || {
        // SAFETY: COM is initialized and released on this thread; strings outlive their calls.
        unsafe {
            let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            // A failure is already reported to the user by the shell.
            let _ = match action {
                OpenAs::Open => open(&path),
                OpenAs::Reveal => reveal(&path),
            };
            if com.is_ok() {
                CoUninitialize();
            }
        }
    });
}

unsafe fn open(path: &str) -> Result<()> {
    let file = wide(path);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOASYNC,
        lpVerb: w!("open"),
        lpFile: PCWSTR(file.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: `file` is alive for the whole synchronous call.
    unsafe { ShellExecuteExW(&mut info) }
}

unsafe fn reveal(path: &str) -> Result<()> {
    let path = wide(path);
    // SAFETY: the item list is freed after use.
    unsafe {
        let mut item = std::ptr::null_mut();
        SHParseDisplayName(PCWSTR(path.as_ptr()), None, &mut item, 0, None)?;
        let result = SHOpenFolderAndSelectItems(item, None, 0);
        CoTaskMemFree(Some(item as *const _));
        result
    }
}

pub fn copy_text(owner: HWND, text: &str) -> Result<()> {
    let text = wide(text);
    // SAFETY: the allocation fits the text and belongs to the clipboard once SetClipboardData succeeds.
    unsafe {
        OpenClipboard(Some(owner))?;
        let result = (|| {
            EmptyClipboard()?;
            let memory = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2)?;
            let data = GlobalLock(memory);
            if data.is_null() {
                return Err(windows::core::Error::from_thread());
            }
            std::ptr::copy_nonoverlapping(text.as_ptr(), data.cast(), text.len());
            let _ = GlobalUnlock(memory);
            SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(memory.0)))?;
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Meta {
    pub size: u64,
    pub modified: u64,
    /// Hidden or a protected system file, which is drawn faded.
    pub hidden: bool,
}

/// The hidden and system attributes.
const HIDDEN: u32 = 0x2 | 0x4;

type Shared = (Mutex<Vec<String>>, Condvar);

/// Reads size and date for on-screen rows only, which is why the index doesn't have to store them.
pub struct MetaLoader {
    wanted: Arc<Shared>,
    loaded: Arc<Mutex<HashMap<String, Option<Meta>>>>,
}

impl MetaLoader {
    pub fn start(notify: impl Fn() + Send + 'static) -> Self {
        let wanted: Arc<Shared> = Arc::default();
        let loaded: Arc<Mutex<HashMap<_, _>>> = Arc::default();
        let (queue, out) = (wanted.clone(), loaded.clone());
        std::thread::spawn(move || {
            loop {
                let guard = queue.0.lock().unwrap();
                let paths = std::mem::take(&mut *queue.1.wait_while(guard, |p| p.is_empty()).unwrap());
                let found: Vec<_> = paths
                    .into_iter()
                    .map(|path| {
                        let meta = std::fs::symlink_metadata(format!(r"\\?\{path}")).ok().map(|m| Meta {
                            size: m.file_size(),
                            modified: m.last_write_time(),
                            hidden: m.file_attributes() & HIDDEN != 0,
                        });
                        (path, meta)
                    })
                    .collect();
                out.lock().unwrap().extend(found);
                notify();
            }
        });
        Self { wanted, loaded }
    }

    /// Replaces whatever was still waiting; only the rows visible now matter.
    pub fn request(&self, paths: Vec<String>) {
        *self.wanted.0.lock().unwrap() = paths;
        self.wanted.1.notify_one();
    }

    pub fn take(&self) -> HashMap<String, Option<Meta>> {
        std::mem::take(&mut *self.loaded.lock().unwrap())
    }
}
