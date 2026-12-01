//! Parallel folder walker, used for the first scan, catch-up scans and live updates.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, RwLock};

use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_DIRECTORY, ERROR_FILE_NOT_FOUND, ERROR_NO_MORE_FILES, ERROR_PATH_NOT_FOUND,
};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Threading::*;
use windows::core::PCWSTR;

use crate::index::{Children, DirId, Index, Subfolder};

/// Junctions and symlinks carry this bit. Cloud-drive folders do not, and are followed.
const NAME_SURROGATE: u32 = 0x2000_0000;
const DRIVE_FIXED: u32 = 3;
/// A folder with more subfolders than this has them queued compressed.
const BATCH: usize = 1024;
/// Two seconds, as a FILETIME. Folders younger than this may be about to be renamed into place.
const FRESH: u64 = 20_000_000;
/// How many folders to visit between handing freed memory back to Windows.
const RELEASE_EVERY: usize = 8192;

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadError {
    /// Deleted, renamed or no longer a folder. Its parent's change takes care of it.
    Gone,
    /// Worth trying again later.
    Failed,
}

/// Sorted children of `path`. On an error the index should stay as it is.
pub fn read_dir(path: &str) -> Result<Children, ReadError> {
    let slash = if path.ends_with('\\') { "" } else { "\\" };
    let pattern = wide(&format!(r"\\?\{path}{slash}*"));
    let mut data = WIN32_FIND_DATAW::default();
    let mut children = Children::default();
    let now = crate::recent::now();

    // SAFETY: `pattern` is NUL-terminated, `data` is a valid out-pointer, the handle is closed below.
    unsafe {
        let handle = match FindFirstFileExW(
            PCWSTR(pattern.as_ptr()),
            FindExInfoBasic,
            (&raw mut data).cast(),
            FindExSearchNameMatch,
            None,
            FIND_FIRST_EX_LARGE_FETCH,
        ) {
            Ok(handle) => handle,
            // Protected folders and empty drive roots have nothing to show.
            Err(e) if [ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND].iter().any(|c| e.code() == c.to_hresult()) => {
                return Ok(children);
            }
            Err(e) if [ERROR_PATH_NOT_FOUND, ERROR_DIRECTORY].iter().any(|c| e.code() == c.to_hresult()) => {
                return Err(ReadError::Gone);
            }
            Err(_) => return Err(ReadError::Failed),
        };
        loop {
            let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(data.cFileName.len());
            let name = &data.cFileName[..len];
            if name != [b'.' as u16] && name != [b'.' as u16; 2] {
                let attributes = data.dwFileAttributes;
                let link = attributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 && data.dwReserved0 & NAME_SURROGATE != 0;
                // Links are listed but never descended into, so they cannot form loops.
                let is_dir = attributes & FILE_ATTRIBUTE_DIRECTORY.0 != 0 && !link;
                children.push(&String::from_utf16_lossy(name), is_dir);
                let created = data.ftCreationTime;
                let created = (created.dwHighDateTime as u64) << 32 | created.dwLowDateTime as u64;
                if is_dir && now.abs_diff(created) < FRESH {
                    children.mark_fresh();
                }
            }
            if let Err(e) = FindNextFileW(handle, &mut data) {
                let _ = FindClose(handle);
                if e.code() != ERROR_NO_MORE_FILES.to_hresult() {
                    return Err(ReadError::Failed);
                }
                break;
            }
        }
    }
    children.sort();
    Ok(children)
}

/// True for real folders, false for files, links and whatever doesn't exist.
pub fn is_folder(path: &str) -> bool {
    std::fs::symlink_metadata(format!(r"\\?\{path}")).is_ok_and(|meta| meta.is_dir())
}

/// A folder to visit. Paths travel with the work, as spelling one out from the index means decompressing names.
pub struct Job {
    pub id: DirId,
    pub path: String,
}

/// Subfolders still to visit, sharing their parent's path. A folder can have 50,000 of them.
struct Batch {
    parent: Box<str>,
    ids: Vec<DirId>,
    /// NUL-terminated, in the same order as `ids`.
    names: String,
    /// The compressed names and their length, until the batch is started.
    packed: Option<(Box<[u8]>, usize)>,
}

impl Batch {
    fn pop(&mut self) -> Option<Job> {
        if let Some((packed, len)) = self.packed.take() {
            let names = zstd::bulk::decompress(&packed, len).ok()?;
            self.names = String::from_utf8(names).ok()?;
        }
        let id = self.ids.pop()?;
        self.names.pop();
        let start = self.names.rfind('\0').map_or(0, |at| at + 1);
        let slash = if self.parent.ends_with('\\') { "" } else { "\\" };
        let path = format!("{}{slash}{}", self.parent, &self.names[start..]);
        self.names.truncate(start);
        Some(Job { id, path })
    }
}

struct Work {
    starts: Vec<Job>,
    batches: Vec<Batch>,
    active: usize,
    failed: Vec<String>,
}

impl Work {
    fn next(&mut self) -> Option<Job> {
        while let Some(batch) = self.batches.last_mut() {
            let job = batch.pop();
            if batch.ids.is_empty() {
                self.batches.pop();
            }
            if job.is_some() {
                return job;
            }
        }
        self.starts.pop()
    }

    fn is_empty(&self) -> bool {
        self.batches.is_empty() && self.starts.is_empty()
    }
}

pub struct Scan<'a> {
    pub index: &'a RwLock<Index>,
    pub stop: &'a AtomicBool,
    /// Folders visited so far, for progress display.
    pub visited: &'a AtomicUsize,
    pub threads: usize,
    /// Runs below normal priority.
    pub background: bool,
    /// Visits every folder below the starting ones. Otherwise only new folders that aren't fresh are
    /// descended into.
    pub deep: bool,
}

impl Scan<'_> {
    /// Re-reads the given folders and returns any that couldn't be read. Call `Index::recycle` afterwards.
    pub fn run(&self, jobs: Vec<Job>) -> Vec<String> {
        let work = Mutex::new(Work { starts: jobs, batches: Vec::new(), active: 0, failed: Vec::new() });
        let wake = Condvar::new();
        std::thread::scope(|scope| {
            for _ in 0..self.threads {
                scope.spawn(|| self.worker(&work, &wake));
            }
        });
        work.into_inner().unwrap().failed
    }

    fn worker(&self, work: &Mutex<Work>, wake: &Condvar) {
        if self.background {
            // SAFETY: only affects the calling thread.
            let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
        }
        let mut state = work.lock().unwrap();
        loop {
            if self.stop.load(Ordering::Relaxed) {
                state.starts.clear();
                state.batches.clear();
            }
            if let Some(job) = state.next() {
                state.active += 1;
                drop(state);
                let result = self.refresh(&job);
                if self.visited.fetch_add(1, Ordering::Relaxed) % RELEASE_EVERY == RELEASE_EVERY - 1 {
                    crate::engine::release_memory();
                }
                state = work.lock().unwrap();
                state.active -= 1;
                let found = result.unwrap_or_else(|error| {
                    if error == ReadError::Failed {
                        state.failed.push(job.path);
                    }
                    Vec::new()
                });
                let wake_others = !found.is_empty();
                state.batches.extend(found);
                if wake_others || (state.active == 0 && state.is_empty()) {
                    wake.notify_all();
                }
            } else if state.active == 0 {
                wake.notify_all();
                return;
            } else {
                state = wake.wait(state).unwrap();
            }
        }
    }

    fn refresh(&self, job: &Job) -> Result<Vec<Batch>, ReadError> {
        let children = read_dir(&job.path)?;
        let mut below: Vec<(DirId, usize)> = {
            let index = self.index.read().unwrap();
            let hash = index.hash_children(&children);
            if !index.is_live(job.id) {
                return Ok(Vec::new());
            }
            if index.hash(job.id) == hash {
                if !self.deep {
                    return Ok(Vec::new());
                }
                // Unchanged, so the stored subfolders line up with the ones just read.
                let positions = (0..children.len()).filter(|&at| children.is_dir(at));
                index.subfolders(job.id).into_iter().zip(positions).collect()
            } else {
                drop(index);
                let mut index = self.index.write().unwrap();
                // Ids are not reused during a scan, so this can only have been deleted, not replaced.
                if !index.is_live(job.id) {
                    return Ok(Vec::new());
                }
                let subfolders = index.set_children(job.id, &children, hash);
                // Going into a folder blocks renaming it. One just created has a change of its own that
                // brings us back, once it has settled.
                let wanted = |sub: &Subfolder| self.deep || (sub.is_new && !children.is_fresh(sub.child));
                subfolders.into_iter().filter(wanted).map(|s| (s.id, s.child)).collect()
            }
        };
        // Depth first in listing order, which keeps related names and ids together and the queue short.
        below.reverse();
        let is_huge = below.len() > BATCH;
        let batches = below
            .chunks(BATCH)
            .map(|part| {
                let mut names = String::new();
                for &(_, at) in part {
                    names.push_str(children.name(at));
                    names.push('\0');
                }
                let mut packed = None;
                if is_huge && let Ok(data) = zstd::bulk::compress(names.as_bytes(), 1) {
                    packed = Some((Box::from(data.as_slice()), names.len()));
                    names = String::new();
                }
                Batch { parent: job.path.as_str().into(), ids: part.iter().map(|&(id, _)| id).collect(), names, packed }
            })
            .collect();
        Ok(batches)
    }
}

pub fn fixed_drives() -> Vec<String> {
    // SAFETY: plain queries with NUL-terminated arguments.
    unsafe {
        let mask = GetLogicalDrives();
        (0..26u8)
            .filter(|i| mask & (1 << i) != 0)
            .map(|i| format!("{}:", (b'A' + i) as char))
            .filter(|drive| GetDriveTypeW(PCWSTR(wide(&format!("{drive}\\")).as_ptr())) == DRIVE_FIXED)
            .collect()
    }
}
