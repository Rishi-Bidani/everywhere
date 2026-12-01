//! Owns the index and the threads that keep it current and searchable.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use windows::Win32::System::Memory::*;

use crate::index::{DirId, Index};
use crate::journal::{self, Progress};
use crate::query::{Category, Query};
use crate::scan::{Job, Scan, fixed_drives};
use crate::search::{Found, rank};
use crate::update;
use crate::watch::{Changes, watch};

pub const RESULT_LIMIT: usize = 1000;
/// More than fits on a screen, few enough to spell out at once.
const FIRST_SCREEN: usize = 40;
/// How far behind the disk the index can be.
const POLL_EVERY: Duration = Duration::from_millis(500);
const CHECK_DRIVES_EVERY: Duration = Duration::from_secs(5);
const RETRY_EVERY: Duration = Duration::from_secs(30);
const RELEASE_EVERY: Duration = Duration::from_secs(10);
const TIDY_EVERY: Duration = Duration::from_secs(600);
/// The journal replays whatever came after a save, so this only bounds how long that takes. Each
/// save writes 26 MB, and the app runs all day.
const SAVE_EVERY: Duration = Duration::from_secs(3600);
const RESCAN_EVERY: Duration = Duration::from_secs(120);
/// Drives can mount late at sign-in, so one that is absent isn't dropped at once.
const FORGET_DRIVE_AFTER: Duration = Duration::from_secs(90);
const MAX_UNREADABLE: usize = 1000;

struct Drive {
    name: String,
    /// Has no journal, so is followed by a watcher.
    watched: bool,
    missing_since: Option<Instant>,
}

/// The index thread's own state.
#[derive(Default)]
struct Upkeep {
    drives: Vec<Drive>,
    rescan: BTreeSet<String>,
    overflowed: BTreeSet<String>,
    unreadable: BTreeSet<String>,
    last_rescan: Option<Instant>,
}

impl Upkeep {
    fn remember_unreadable(&mut self, paths: Vec<String>) {
        for path in paths {
            if self.unreadable.len() < MAX_UNREADABLE {
                self.unreadable.insert(path);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Status,
    Changed,
    Results,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Loading,
    Indexing,
    CatchingUp,
    Live,
}

pub struct Results {
    pub generation: u64,
    pub query: Query,
    pub found: Found,
    pub elapsed: Duration,
    /// Just the first screen. The rest follows with the same generation.
    pub partial: bool,
}

struct Request {
    generation: u64,
    text: String,
    category: Category,
}

/// Hands freed heap pages back to Windows.
pub fn release_memory() {
    // HEAP_OPTIMIZE_RESOURCES_INFORMATION: version, then flags.
    let info = [1u32, 0];
    // SAFETY: `info` is valid for the stated size; a null heap means every heap in the process.
    let _ =
        unsafe { HeapSetInformation(None, HeapOptimizeResources, Some((&raw const info).cast()), size_of_val(&info)) };
}

pub struct Engine {
    index: RwLock<Index>,
    file: PathBuf,
    notify: Box<dyn Fn(Event) + Send + Sync>,
    changes: Changes,
    status: Mutex<Status>,
    stop: AtomicBool,
    visited: AtomicUsize,
    /// Saving before the load finishes would replace a good index with an empty one.
    loaded: AtomicBool,
    saved_stamp: AtomicU64,
    saving: Mutex<()>,
    generation: AtomicU64,
    request: Mutex<Option<Request>>,
    requested: Condvar,
    results: Mutex<Option<Results>>,
}

impl Engine {
    pub fn start(file: PathBuf, notify: impl Fn(Event) + Send + Sync + 'static) -> Arc<Self> {
        let engine = Arc::new(Self {
            index: RwLock::default(),
            file,
            notify: Box::new(notify),
            changes: Changes::default(),
            status: Mutex::new(Status::Loading),
            stop: AtomicBool::new(false),
            visited: AtomicUsize::new(0),
            loaded: AtomicBool::new(false),
            saved_stamp: AtomicU64::new(0),
            saving: Mutex::new(()),
            generation: AtomicU64::new(0),
            request: Mutex::new(None),
            requested: Condvar::new(),
            results: Mutex::new(None),
        });
        let indexer = engine.clone();
        std::thread::spawn(move || indexer.index_loop());
        let searcher = engine.clone();
        std::thread::spawn(move || searcher.search_loop());
        engine
    }

    pub fn status(&self) -> Status {
        *self.status.lock().unwrap()
    }

    /// Never waits, so it is safe to call while painting.
    pub fn count(&self) -> Option<usize> {
        self.index.try_read().ok().map(|index| index.len())
    }

    /// Starts a search, cancelling the previous one. Returns the generation its results will carry.
    pub fn search(&self, text: String, category: Category) -> u64 {
        let mut request = self.request.lock().unwrap();
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        *request = Some(Request { generation, text, category });
        self.requested.notify_one();
        generation
    }

    pub fn take_results(&self) -> Option<Results> {
        self.results.lock().unwrap().take()
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.save();
    }

    fn set_status(&self, status: Status) {
        *self.status.lock().unwrap() = status;
        (self.notify)(Event::Status);
    }

    fn save(&self) {
        if !self.loaded.load(Ordering::Acquire) {
            return;
        }
        let _guard = self.saving.lock().unwrap();
        let index = self.index.read().unwrap();
        let stamp = index.save_stamp();
        if stamp == self.saved_stamp.load(Ordering::Relaxed) {
            return;
        }
        // A failed save only costs a slower next start, and is retried at the next interval.
        if index.save(&self.file).is_ok() {
            self.saved_stamp.store(stamp, Ordering::Relaxed);
        }
    }

    /// Keeps the index current for as long as the app runs.
    fn index_loop(self: Arc<Self>) {
        let loaded = Index::load(&self.file).unwrap_or_default();
        *self.index.write().unwrap() = loaded;
        self.loaded.store(true, Ordering::Release);
        self.set_status(Status::CatchingUp);

        let mut upkeep = Upkeep::default();
        self.sync_drives(&mut upkeep);
        (self.notify)(Event::Changed);
        self.update(&mut upkeep);
        self.save();
        release_memory();
        self.set_status(Status::Live);

        let now = Instant::now();
        let (mut checked, mut retried, mut tidied, mut saved, mut released) = (now, now, now, now, now);
        while !self.stop.load(Ordering::Relaxed) {
            std::thread::sleep(POLL_EVERY);
            if checked.elapsed() >= CHECK_DRIVES_EVERY {
                self.sync_drives(&mut upkeep);
                checked = Instant::now();
            }
            if retried.elapsed() >= RETRY_EVERY {
                let again = std::mem::take(&mut upkeep.unreadable);
                self.changes.pending.lock().unwrap().folders.extend(again);
                retried = Instant::now();
            }
            let worked = self.update(&mut upkeep);
            if worked && released.elapsed() >= RELEASE_EVERY {
                release_memory();
                released = Instant::now();
            }
            if tidied.elapsed() >= TIDY_EVERY {
                if self.index.read().unwrap().needs_compact() {
                    self.index.write().unwrap().compact();
                    release_memory();
                }
                tidied = Instant::now();
            }
            if saved.elapsed() >= SAVE_EVERY {
                self.save();
                saved = Instant::now();
            }
        }
    }

    /// Follows drives as they come and go. The app can now run for weeks, and at sign-in some drives
    /// appear late.
    fn sync_drives(self: &Arc<Self>, upkeep: &mut Upkeep) {
        let present = fixed_drives();
        for name in &present {
            match upkeep.drives.iter_mut().find(|drive| drive.name == *name) {
                Some(drive) => {
                    if drive.missing_since.take().is_some() && drive.watched {
                        // The old watcher ended when the drive went away.
                        self.start_watcher(drive);
                        upkeep.rescan.insert(name.clone());
                    }
                    if drive.watched && journal::position(name).is_some() {
                        // It was locked or still mounting. The watcher it has does no harm.
                        drive.watched = false;
                        upkeep.rescan.insert(name.clone());
                    }
                }
                None => {
                    self.index.write().unwrap().add_root(name);
                    let mut drive = Drive { name: name.clone(), watched: false, missing_since: None };
                    if journal::position(name).is_none() {
                        self.start_watcher(&mut drive);
                        // Nothing records what changed while the app was closed.
                        upkeep.rescan.insert(name.clone());
                    } else if self.index.read().unwrap().position(name).is_none() {
                        upkeep.rescan.insert(name.clone());
                    }
                    upkeep.drives.push(drive);
                }
            }
        }

        let roots = self.index.read().unwrap().roots();
        for (id, name) in roots {
            if present.contains(&name) {
                continue;
            }
            let at = match upkeep.drives.iter().position(|drive| drive.name == name) {
                Some(at) => at,
                None => {
                    upkeep.drives.push(Drive { name: name.clone(), watched: false, missing_since: None });
                    upkeep.drives.len() - 1
                }
            };
            let since = *upkeep.drives[at].missing_since.get_or_insert_with(Instant::now);
            if since.elapsed() >= FORGET_DRIVE_AFTER {
                self.index.write().unwrap().remove_root(id);
                upkeep.drives.swap_remove(at);
                upkeep.rescan.remove(&name);
                (self.notify)(Event::Changed);
            }
        }
    }

    fn start_watcher(self: &Arc<Self>, drive: &mut Drive) {
        drive.watched = true;
        let (engine, name) = (self.clone(), drive.name.clone());
        // Watch before scanning, so nothing that happens during the scan is missed.
        std::thread::spawn(move || watch(&name, &engine.changes));
    }

    /// Applies everything new from the journals and watchers. Returns whether there was anything.
    fn update(self: &Arc<Self>, upkeep: &mut Upkeep) -> bool {
        let mut pending = std::mem::take(&mut *self.changes.pending.lock().unwrap());
        let mut reached = Vec::new();

        for drive in upkeep.drives.iter().filter(|drive| !drive.watched && drive.missing_since.is_none()) {
            if upkeep.rescan.contains(&drive.name) {
                continue;
            }
            let Some(from) = self.index.read().unwrap().position(&drive.name) else { continue };
            match journal::read(&drive.name, from, &mut pending) {
                Progress::UpTo(position) if position != from => reached.push((drive.name.clone(), position)),
                Progress::UpTo(_) | Progress::Unavailable => {}
                Progress::Lost => {
                    upkeep.rescan.insert(drive.name.clone());
                }
            }
        }
        // A watcher that overflows doesn't get to rescan a drive over and over.
        upkeep.overflowed.append(&mut pending.overflowed);
        if !upkeep.overflowed.is_empty() && upkeep.last_rescan.is_none_or(|at| at.elapsed() >= RESCAN_EVERY) {
            upkeep.rescan.append(&mut upkeep.overflowed);
        }

        let worked = !pending.is_empty();
        if worked {
            let before = self.index.read().unwrap().revision();
            upkeep.remember_unreadable(update::apply(&self.index, &self.stop, &self.visited, &pending));
            if self.index.read().unwrap().revision() != before {
                (self.notify)(Event::Changed);
            }
        }
        // Only once applied, so quitting or crashing midway replays rather than skips.
        if !reached.is_empty() && !self.stop.load(Ordering::Relaxed) {
            let mut index = self.index.write().unwrap();
            for (name, position) in reached {
                index.set_position(&name, position);
            }
        }

        if upkeep.rescan.is_empty() {
            return worked;
        }
        self.rescan(upkeep);
        true
    }

    fn rescan(self: &Arc<Self>, upkeep: &mut Upkeep) {
        let mut wanted = std::mem::take(&mut upkeep.rescan);
        // Absent drives stay queued until they return or are forgotten.
        for drive in upkeep.drives.iter().filter(|drive| drive.missing_since.is_some()) {
            if wanted.remove(&drive.name) {
                upkeep.rescan.insert(drive.name.clone());
            }
        }
        let mut starts = Vec::new();
        for drive in upkeep.drives.iter_mut() {
            if drive.missing_since.is_some() || !wanted.contains(&drive.name) {
                continue;
            }
            // Taken before reading the disk, so changes made meanwhile get replayed.
            let start = journal::position(&drive.name);
            if start.is_none() && !drive.watched {
                self.start_watcher(drive);
            }
            starts.push((drive.name.clone(), start));
        }

        let (jobs, first_index) = {
            let index = self.index.read().unwrap();
            let roots: Vec<(DirId, String)> =
                index.roots().into_iter().filter(|(_, name)| starts.iter().any(|(n, _)| n == name)).collect();
            let first_index = roots.iter().any(|&(id, _)| index.hash(id) == 0);
            let jobs: Vec<Job> = roots.into_iter().map(|(id, name)| Job { id, path: format!("{name}\\") }).collect();
            (jobs, first_index)
        };
        if jobs.is_empty() {
            return;
        }

        self.set_status(if first_index { Status::Indexing } else { Status::CatchingUp });
        if first_index {
            self.index.write().unwrap().begin_bulk();
        }
        let cores = std::thread::available_parallelism().map_or(4, |n| n.get());
        let failed = Scan {
            index: &self.index,
            stop: &self.stop,
            visited: &self.visited,
            threads: if first_index { (cores * 3 / 4).clamp(2, 6) } else { (cores / 4).clamp(1, 4) },
            background: !first_index,
            deep: true,
        }
        .run(jobs);
        upkeep.remember_unreadable(failed);
        {
            let mut index = self.index.write().unwrap();
            let finished = !self.stop.load(Ordering::Relaxed);
            if finished && (first_index || index.needs_compact()) {
                index.compact();
            } else {
                index.recycle();
                index.forget_recent();
            }
            if finished {
                for (name, start) in starts {
                    if let Some(position) = start {
                        index.set_position(&name, position);
                    }
                }
            }
        }
        upkeep.last_rescan = Some(Instant::now());
        self.save();
        release_memory();
        self.set_status(Status::Live);
        (self.notify)(Event::Changed);
    }

    fn publish(&self, results: Results) {
        *self.results.lock().unwrap() = Some(results);
        (self.notify)(Event::Results);
    }

    fn search_loop(self: Arc<Self>) {
        loop {
            let guard = self.request.lock().unwrap();
            let mut guard = self.requested.wait_while(guard, |r| r.is_none()).unwrap();
            let Some(Request { generation, text, category }) = guard.take() else { continue };
            drop(guard);

            let query = Query::parse(&text, category);
            let cancelled = || self.generation.load(Ordering::Relaxed) != generation;
            let index = self.index.read().unwrap();
            let started = Instant::now();
            if let Some(ranked) = rank(&index, &query, RESULT_LIMIT, &cancelled) {
                let first = ranked.resolve(&index, FIRST_SCREEN);
                let elapsed = started.elapsed();
                let partial = ranked.len() > FIRST_SCREEN;
                self.publish(Results { generation, query, found: first, elapsed, partial });
                if partial && !cancelled() {
                    let found = ranked.resolve(&index, RESULT_LIMIT);
                    let query = Query::parse(&text, category);
                    self.publish(Results { generation, query, found, elapsed, partial: false });
                }
            }
            index.forget_recent();
            drop(index);
            release_memory();
        }
    }
}
