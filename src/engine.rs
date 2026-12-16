//! Owns the index and the threads that keep it current and searchable.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use windows::Win32::System::Memory::*;
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL};

use crate::index::{DirId, Index};
use crate::journal::{self, Progress};
use crate::query::{Category, Query};
use crate::recent::{self, Follower, Item, Recent, SETTLE};
use crate::scan::{Job, Scan, fixed_drives};
use crate::search::{Found, rank};
use crate::sort::{self, Matches, Order, Remembered, Sort};
use crate::update;
use crate::watch::{Changes, watch};

pub const RESULT_LIMIT: usize = 1000;
pub const RECENT_LIMIT: usize = 300;
/// The most matches sorted by name, size or date. Past this, the best this many are.
pub const SORT_LIMIT: usize = 50_000;
const FOLLOW_EVERY: Duration = Duration::from_secs(1);
const PRUNE_EVERY: Duration = Duration::from_secs(60);
const REFILL_EVERY: Duration = Duration::from_secs(600);
/// More than fits on a screen, few enough to spell out at once.
const FIRST_SCREEN: usize = 40;
/// Changes this new are left for the next poll, so folders aren't opened while being renamed into
/// place. With the polling, the index is up to about a second and a half behind the disk.
const INDEX_SETTLE: u64 = 10_000_000;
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
    /// The list of recent changes is different.
    Recent,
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
    /// When the text was empty, the recent changes. `found` is then empty.
    pub recent: Option<Vec<Item>>,
    /// Just the first screen. The rest follows with the same generation.
    pub partial: bool,
}

struct Request {
    generation: u64,
    text: String,
    category: Category,
    noise: bool,
    sort: Sort,
    within: Option<String>,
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
    recent: Mutex<Recent>,
    recent_file: PathBuf,
    recent_saved: AtomicU64,
    noise_wanted: AtomicBool,
    /// False while the recent list is first being filled in.
    gathered: AtomicBool,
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
    /// Sizes and dates read for sorting.
    remembered: Remembered,
    sorting: sort::Progress,
}

impl Engine {
    pub fn start(file: PathBuf, notify: impl Fn(Event) + Send + Sync + 'static) -> Arc<Self> {
        let recent_file = file.with_file_name("recent.bin");
        let engine = Arc::new(Self {
            index: RwLock::default(),
            recent: Mutex::new(Recent::load(&recent_file).unwrap_or_default()),
            recent_file,
            recent_saved: AtomicU64::new(0),
            gathered: AtomicBool::new(false),
            noise_wanted: AtomicBool::new(false),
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
            remembered: Remembered::default(),
            sorting: sort::Progress::default(),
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

    /// Whether an empty recent list really is empty.
    pub fn has_gathered_recent(&self) -> bool {
        self.gathered.load(Ordering::Relaxed)
    }

    /// Nobody is looking, so noise can be left unopened and sizes read for sorting dropped.
    pub fn forget_noise(&self) {
        self.noise_wanted.store(false, Ordering::Relaxed);
        self.remembered.clear();
    }

    /// How many of how many matches have been read from disk, while sorting by size or date.
    pub fn sorting(&self) -> Option<(usize, usize)> {
        self.sorting.get()
    }

    /// Starts a search, cancelling the previous one. Returns the generation its results will carry.
    /// With no text it lists recent changes, with `noise` only if asked for.
    /// With `within`, only what is inside that folder matches, and nothing does if it isn't indexed.
    pub fn search(&self, text: String, category: Category, noise: bool, sort: Sort, within: Option<String>) -> u64 {
        self.noise_wanted.store(noise, Ordering::Relaxed);
        let mut request = self.request.lock().unwrap();
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        *request = Some(Request { generation, text, category, noise, sort, within });
        self.requested.notify_one();
        generation
    }

    /// How many entries each subfolder of `folder` holds, by name, or nothing if it isn't indexed.
    /// Waits for the index, so call it off the window's thread.
    pub fn subfolder_counts(&self, folder: &str) -> Vec<(String, usize)> {
        let index = self.index.read().unwrap();
        let counts = index.resolve(folder).map(|id| index.subfolder_counts(id)).unwrap_or_default();
        index.forget_recent();
        counts
    }

    pub fn take_results(&self) -> Option<Results> {
        self.results.lock().unwrap().take()
    }

    pub fn shutdown(&self) {
        self.stop.store(true, Ordering::Relaxed);
        self.save();
        self.save_recent();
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

    fn save_recent(&self) {
        let recent = self.recent.lock().unwrap();
        let stamp = recent.save_stamp();
        // A failed save only costs some history.
        if stamp != self.recent_saved.load(Ordering::Relaxed) && recent.save(&self.recent_file).is_ok() {
            self.recent_saved.store(stamp, Ordering::Relaxed);
        }
    }

    /// Keeps the recent list current. It has its own journal positions, so it can't hold up the index.
    fn recent_loop(&self) {
        // SAFETY: only affects the calling thread.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
        let mut follower = Follower::new(SETTLE);
        let mut follow = |drives: &[String]| {
            let wanted = self.noise_wanted.load(Ordering::Relaxed);
            let mut changed = follower.want_noise(&self.recent, drives, wanted, &self.stop);
            for drive in drives {
                changed |= follower.follow(&self.recent, drive, &self.stop);
            }
            if changed {
                (self.notify)(Event::Recent);
            }
        };
        let mut drives = fixed_drives();
        follow(&drives);

        let now = Instant::now();
        let (mut checked, mut saved, mut pruned) = (now, now, now);
        let mut refilled: Option<Instant> = None;
        while !self.stop.load(Ordering::Relaxed) {
            if !self.recent.lock().unwrap().swept() {
                for drive in &drives {
                    recent::sweep(&self.recent, &format!("{drive}\\"), &self.stop, || {
                        follow(&drives);
                        (self.notify)(Event::Recent);
                        release_memory();
                    });
                }
                if self.stop.load(Ordering::Relaxed) {
                    return;
                }
                self.recent.lock().unwrap().set_swept();
                self.save_recent();
                release_memory();
            }
            if !self.gathered.swap(true, Ordering::Relaxed) {
                (self.notify)(Event::Recent);
                self.save_recent();
            }
            std::thread::sleep(FOLLOW_EVERY);
            if checked.elapsed() >= CHECK_DRIVES_EVERY {
                drives = fixed_drives();
                checked = Instant::now();
            }
            follow(&drives);
            if pruned.elapsed() >= PRUNE_EVERY {
                recent::prune(&self.recent);
                pruned = Instant::now();
            }
            if refilled.is_none_or(|at| at.elapsed() >= REFILL_EVERY) {
                let mut recent = self.recent.lock().unwrap();
                if recent.has_gaps() {
                    recent.refill();
                    refilled = Some(Instant::now());
                }
            }
            if saved.elapsed() >= SAVE_EVERY {
                self.save_recent();
                saved = Instant::now();
            }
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
        // Not sooner, so its work doesn't add to the first index's peak.
        let follower = self.clone();
        std::thread::spawn(move || follower.recent_loop());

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
            match journal::read(&drive.name, from, recent::now().saturating_sub(INDEX_SETTLE), &mut pending) {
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
            // Before it's applied, so a sort that sees the change can't keep what was read before.
            self.remembered.forget(&pending.folders, &pending.replaced);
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
            let Some(Request { generation, text, category, noise, sort, within }) = guard.take() else { continue };
            drop(guard);

            let mut query = Query::parse(&text, category);
            if text.trim().is_empty() {
                let started = Instant::now();
                let mut items = recent::list(&self.recent, category, noise, RECENT_LIMIT);
                sort::recent(&mut items, sort);
                let recent = Some(items);
                let (found, elapsed) = (Found::default(), started.elapsed());
                self.publish(Results { generation, query, found, elapsed, recent, partial: false });
                continue;
            }
            let cancelled = || self.generation.load(Ordering::Relaxed) != generation;
            let index = self.index.read().unwrap();
            let started = Instant::now();
            let scope = within.as_deref().map(|folder| index.resolve(folder));
            match scope {
                Some(Some(folder)) => query = query.within(folder),
                Some(None) => {
                    drop(index);
                    let (found, elapsed) = (Found::default(), started.elapsed());
                    self.publish(Results { generation, query, found, elapsed, recent: None, partial: false });
                    continue;
                }
                None => {}
            }
            if sort.by != Order::Best {
                // Spelled out first, so changes don't wait while the disk is read.
                let ranked = rank(&index, &query, SORT_LIMIT, &cancelled);
                // Each step hands back what the one before used, as they add up past 50 MB otherwise.
                release_memory();
                let matches = ranked.and_then(|ranked| Matches::spell(&ranked, &index, &cancelled));
                index.forget_recent();
                drop(index);
                release_memory();
                if let Some(matches) = matches
                    && let Some(found) =
                        sort::sort(&matches, sort, RESULT_LIMIT, &self.remembered, &self.sorting, &cancelled)
                {
                    let elapsed = started.elapsed();
                    self.publish(Results { generation, query, found, elapsed, recent: None, partial: false });
                }
                release_memory();
                continue;
            }
            if let Some(ranked) = rank(&index, &query, RESULT_LIMIT, &cancelled) {
                let first = ranked.resolve(&index, FIRST_SCREEN);
                let elapsed = started.elapsed();
                let partial = ranked.len() > FIRST_SCREEN;
                self.publish(Results { generation, query, found: first, elapsed, recent: None, partial });
                if partial && !cancelled() {
                    let found = ranked.resolve(&index, RESULT_LIMIT);
                    let mut query = Query::parse(&text, category);
                    if let Some(Some(folder)) = scope {
                        query = query.within(folder);
                    }
                    self.publish(Results { generation, query, found, elapsed, recent: None, partial: false });
                }
            }
            index.forget_recent();
            drop(index);
            release_memory();
        }
    }
}
