//! The NTFS change journal, as a normal user can read it.
//!
//! `FSCTL_READ_UNPRIVILEGED_USN_JOURNAL` needs no elevation. It blanks the names but keeps the ids
//! of the file and its folder, and a folder's id is enough to list it again. Because the journal
//! is on disk, it also covers the time Everywhere was not running.

use std::collections::HashSet;

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::DeviceIoControl;
use windows::core::PCWSTR;

use crate::scan::wide;
use crate::watch::Pending;

const QUERY: u32 = 0x0009_00f4;
const READ_UNPRIVILEGED: u32 = 0x0009_03ab;

const CREATED: u32 = 0x0000_0100;
const DELETED: u32 = 0x0000_0200;
const SECURITY_CHANGED: u32 = 0x0000_0800;
const RENAMED_FROM: u32 = 0x0000_1000;
const RENAMED_TO: u32 = 0x0000_2000;
const LINK_CHANGED: u32 = 0x0001_0000;
const REPARSE_CHANGED: u32 = 0x0010_0000;
/// What can change a listing. Leaving out writes keeps the reads tiny.
const STRUCTURAL: u32 =
    CREATED | DELETED | SECURITY_CHANGED | RENAMED_FROM | RENAMED_TO | LINK_CHANGED | REPARSE_CHANGED;

const RECORD_HEADER: usize = 60;
const READ_SIZE: usize = 256 * 1024;
/// Past this, re-reading the whole drive is simpler and takes less memory.
const MAX_FOLDERS: usize = 30_000;

/// How far into a drive's journal the index is up to date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub journal: u64,
    pub next: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// The changes were added, and reach up to here.
    UpTo(Position),
    /// Changes are missing, so the drive has to be read again.
    Lost,
    /// The drive can't be opened right now. Try again later from the same position.
    Unavailable,
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: owned and closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// `drive` is like `C:`. The handle is never kept, so it can't hold up ejecting or locking the drive.
fn open(drive: &str) -> Option<Handle> {
    let path = wide(&format!("{drive}\\"));
    // SAFETY: NUL-terminated path, and asking for no access at all is enough for these requests.
    unsafe {
        CreateFileW(
            PCWSTR(path.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            None,
        )
    }
    .ok()
    .map(Handle)
}

fn request(handle: &Handle, code: u32, input: &[u8], out: &mut [u8]) -> Option<usize> {
    let mut got = 0;
    let input_at = (!input.is_empty()).then_some(input.as_ptr().cast());
    // SAFETY: both buffers are valid for the lengths given, and the handle is synchronous.
    unsafe {
        DeviceIoControl(
            handle.0,
            code,
            input_at,
            input.len() as u32,
            Some(out.as_mut_ptr().cast()),
            out.len() as u32,
            Some(&mut got),
            None,
        )
    }
    .ok()?;
    Some((got as usize).min(out.len()))
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    u32_at(bytes, at) as u64 | (u32_at(bytes, at + 4) as u64) << 32
}

struct Extent {
    journal: u64,
    first: u64,
    next: u64,
}

fn query(handle: &Handle) -> Option<Extent> {
    let mut out = [0; 80];
    (request(handle, QUERY, &[], &mut out)? >= 24).then(|| Extent {
        journal: u64_at(&out, 0),
        first: u64_at(&out, 8),
        next: u64_at(&out, 16),
    })
}

fn read_from(handle: &Handle, position: Position, out: &mut [u8]) -> Option<usize> {
    // READ_USN_JOURNAL_DATA_V0: start, reasons, only on close, timeout, bytes to wait for, journal.
    let mut input = [0; 40];
    input[..8].copy_from_slice(&position.next.to_le_bytes());
    input[8..12].copy_from_slice(&STRUCTURAL.to_le_bytes());
    input[32..].copy_from_slice(&position.journal.to_le_bytes());
    request(handle, READ_UNPRIVILEGED, &input, out).filter(|&got| got >= 8)
}

/// The journal's end, or `None` if this drive has none that can be read (FAT, exFAT, ReFS).
pub fn position(drive: &str) -> Option<Position> {
    let handle = open(drive)?;
    let extent = query(&handle)?;
    let position = Position { journal: extent.journal, next: extent.next };
    read_from(&handle, position, &mut [0; 4096])?;
    Some(position)
}

/// Adds what changed since `from` to `pending`.
pub fn read(drive: &str, from: Position, pending: &mut Pending) -> Progress {
    let Some(handle) = open(drive) else { return Progress::Unavailable };
    let Some(extent) = query(&handle) else { return Progress::Lost };
    if from.journal != extent.journal || from.next < extent.first || from.next > extent.next {
        return Progress::Lost;
    }
    if from.next == extent.next {
        return Progress::UpTo(from);
    }

    let mut relist = HashSet::new();
    let mut replaced = HashSet::new();
    let mut buf = vec![0; READ_SIZE];
    let mut at = from;
    while at.next < extent.next {
        let Some(got) = read_from(&handle, at, &mut buf) else { return Progress::Lost };
        if collect(&buf[8..got], &mut relist, &mut replaced).is_none() || relist.len() + replaced.len() > MAX_FOLDERS {
            return Progress::Lost;
        }
        let next = u64_at(&buf, 0);
        if next <= at.next {
            break;
        }
        at.next = next;
    }
    drop(buf);

    // Ids with no path are deleted folders. The folder each was in has a record of its own.
    pending.folders.extend(relist.into_iter().filter_map(|id| path_of(&handle, id)));
    pending.replaced.extend(replaced.into_iter().filter_map(|id| path_of(&handle, id)));
    Progress::UpTo(at)
}

/// Sorts records into folders to list again and folders whose whole contents may be different.
fn collect(records: &[u8], relist: &mut HashSet<u64>, replaced: &mut HashSet<u64>) -> Option<()> {
    let mut at = 0;
    while at + RECORD_HEADER <= records.len() {
        let len = u32_at(records, at) as usize;
        let record = records.get(at..at + len).filter(|record| record.len() >= RECORD_HEADER)?;
        // Major version 2, the only one this request format returns.
        if u32_at(record, 4) & 0xffff != 2 {
            return None;
        }
        let reason = u32_at(record, 40);
        let is_dir = u32_at(record, 52) & FILE_ATTRIBUTE_DIRECTORY.0 != 0;
        // A file's permissions don't change any listing.
        if is_dir || reason & (STRUCTURAL & !SECURITY_CHANGED) != 0 {
            relist.insert(u64_at(record, 16));
        }
        if is_dir {
            let id = u64_at(record, 8);
            if reason & RENAMED_TO != 0 {
                // A rename onto the name of another folder leaves the parent's listing identical.
                replaced.insert(id);
            } else if reason & (CREATED | SECURITY_CHANGED | REPARSE_CHANGED) != 0 {
                // The same goes for deleting and recreating, and permissions hide or reveal contents.
                relist.insert(id);
            }
        }
        at += len;
    }
    Some(())
}

fn path_of(volume: &Handle, id: u64) -> Option<String> {
    let descriptor = FILE_ID_DESCRIPTOR {
        dwSize: size_of::<FILE_ID_DESCRIPTOR>() as u32,
        Type: FileIdType,
        Anonymous: FILE_ID_DESCRIPTOR_0 { FileId: id as i64 },
    };
    let mut buf = [0u16; 1024];
    // SAFETY: the descriptor and buffers outlive the calls, and the handle is closed by its guard.
    unsafe {
        let file = OpenFileById(
            volume.0,
            &descriptor,
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            // A junction is itself, not the folder it points at.
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        )
        .ok()
        .map(Handle)?;
        let len = GetFinalPathNameByHandleW(file.0, &mut buf, FILE_NAME_NORMALIZED) as usize;
        let mut long = Vec::new();
        let path = if len > buf.len() {
            long.resize(len, 0);
            let len = GetFinalPathNameByHandleW(file.0, &mut long, FILE_NAME_NORMALIZED) as usize;
            long.get(..len)?
        } else {
            &buf[..len]
        };
        let path = String::from_utf16_lossy(path);
        path.strip_prefix(r"\\?\").map(str::to_owned)
    }
}
