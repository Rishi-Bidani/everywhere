//! Change notifications for drives without a journal (FAT, exFAT). These need no administrator rights.

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, ERROR_NOTIFY_ENUM_DIR};
use windows::Win32::Storage::FileSystem::*;
use windows::core::PCWSTR;

use crate::scan::wide;

const MAX_PENDING: usize = 50_000;

#[derive(Default)]
pub struct Pending {
    /// Folders whose children changed. Sorted, so parents come before their children.
    pub folders: BTreeSet<String>,
    /// Paths that appeared. For a folder, everything below may differ even if its name was there before.
    pub replaced: BTreeSet<String>,
    /// Drives that lost notifications and have to be read again.
    pub overflowed: BTreeSet<String>,
}

impl Pending {
    pub fn is_empty(&self) -> bool {
        self.folders.is_empty() && self.replaced.is_empty() && self.overflowed.is_empty()
    }
}

#[derive(Default)]
pub struct Changes {
    pub pending: Mutex<Pending>,
}

impl Changes {
    fn add(&self, root: &str, bytes: Option<&[u8]>) {
        let mut pending = self.pending.lock().unwrap();
        match bytes {
            Some(bytes) if pending.folders.len() + pending.replaced.len() < MAX_PENDING => {
                add_changes(root, bytes, &mut pending);
            }
            _ => {
                pending.overflowed.insert(root.to_owned());
            }
        }
    }
}

/// Blocks for as long as the drive can be watched.
pub fn watch(root: &str, changes: &Changes) {
    let path = wide(&format!("{root}\\"));
    // DWORD-aligned, as the API requires.
    let mut buf = vec![0u32; 16 * 1024];
    let size = (buf.len() * 4) as u32;

    // SAFETY: the buffer outlives each synchronous call and `size` is its length in bytes.
    unsafe {
        let Ok(handle) = CreateFileW(
            PCWSTR(path.as_ptr()),
            FILE_LIST_DIRECTORY.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        ) else {
            return;
        };
        loop {
            let mut got = 0;
            let result = ReadDirectoryChangesW(
                handle,
                buf.as_mut_ptr().cast(),
                size,
                true,
                FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME,
                Some(&mut got),
                None,
                None,
            );
            match result {
                Ok(()) if got == 0 => changes.add(root, None),
                Ok(()) => {
                    let bytes = std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), got.min(size) as usize);
                    changes.add(root, Some(bytes));
                }
                Err(e) if e.code() == ERROR_NOTIFY_ENUM_DIR.to_hresult() => {
                    changes.add(root, None);
                    std::thread::sleep(Duration::from_secs(1));
                }
                Err(_) => break,
            }
        }
        let _ = CloseHandle(handle);
    }
}

/// Walks a FILE_NOTIFY_INFORMATION chain.
fn add_changes(root: &str, bytes: &[u8], pending: &mut Pending) {
    let field = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    let mut at = 0;
    while let (Some(next), Some(action), Some(len)) = (field(at), field(at + 4), field(at + 8)) {
        let Some(name) = bytes.get(at + 12..at + 12 + len) else { break };
        let name: Vec<u16> = name.as_chunks::<2>().0.iter().map(|&c| u16::from_le_bytes(c)).collect();
        let name = String::from_utf16_lossy(&name);
        pending.folders.insert(match name.rsplit_once('\\') {
            Some((parent, _)) => format!("{root}\\{parent}"),
            None => format!("{root}\\"),
        });
        if action == FILE_ACTION_ADDED.0 as usize || action == FILE_ACTION_RENAMED_NEW_NAME.0 as usize {
            pending.replaced.insert(format!("{root}\\{name}"));
        }
        if next == 0 {
            break;
        }
        at += next;
    }
}
