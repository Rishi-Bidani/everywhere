//! Orders matches by name, size or date instead of by how well they match.
//!
//! The index holds names only, so sizes and dates are read from disk for every match being sorted.
//! `GetFileAttributesExW` reads them without opening the file, so it can't hold up a rename. The
//! matches are spelled out first, so the index can be let go of while the disk is read, and what
//! was read is remembered for a while, so sorting again only reads what changed.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher, Hasher, RandomState};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use windows::Win32::Storage::FileSystem::{GetFileAttributesExW, GetFileExInfoStandard, WIN32_FILE_ATTRIBUTE_DATA};
use windows::Win32::UI::Shell::StrCmpLogicalW;
use windows::core::PCWSTR;

use crate::engine::release_memory;
use crate::index::Index;
use crate::recent::Item;
use crate::scan::wide;
use crate::search::{Found, Hit, Ranked, threads};

/// How many matches are spelled out at a time.
const CHUNK: usize = 2048;
/// How long a size or date read from disk is trusted. Writing to a file changes neither its name
/// nor its folder, so nothing else says when it grew.
const TRUSTED_FOR: Duration = Duration::from_secs(30);
/// Past this many, the oldest reads are dropped.
const REMEMBER_AT_MOST: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Order {
    /// How well they match, best first.
    #[default]
    Best,
    Name,
    Size,
    Date,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Sort {
    pub by: Order,
    pub descending: bool,
}

impl Sort {
    /// How a column sorts when first picked: names A to Z, the biggest and the newest first.
    pub fn first(by: Order) -> Self {
        Self { by, descending: matches!(by, Order::Size | Order::Date) }
    }

    /// Picking a column again reverses it, and a third time goes back to the best matches.
    pub fn then(self, by: Order) -> Self {
        if self.by != by {
            Self::first(by)
        } else if self == Self::first(by) {
            Self { descending: !self.descending, ..self }
        } else {
            Self::default()
        }
    }

    /// Whether it reads from disk.
    pub fn reads_disk(self) -> bool {
        matches!(self.by, Order::Size | Order::Date)
    }

    /// What it's saved as.
    pub fn id(self) -> String {
        let by = match self.by {
            Order::Best => return "best".to_owned(),
            Order::Name => "name",
            Order::Size => "size",
            Order::Date => "date",
        };
        format!("{by}-{}", if self.descending { "down" } else { "up" })
    }

    pub fn parse(id: &str) -> Option<Self> {
        if id == "best" {
            return Some(Self::default());
        }
        let (by, direction) = id.split_once('-')?;
        let by = match by {
            "name" => Order::Name,
            "size" => Order::Size,
            "date" => Order::Date,
            _ => return None,
        };
        let descending = match direction {
            "up" => false,
            "down" => true,
            _ => return None,
        };
        Some(Self { by, descending })
    }
}

/// Size, and when it was last written to.
type Attributes = (u64, u64);

/// What was read for a folder and name, and how many seconds in.
#[derive(Clone, Copy)]
struct Read {
    size: u64,
    /// `UNREADABLE` if it couldn't be read.
    modified: u64,
    at: u32,
}

const UNREADABLE: u64 = u64::MAX;
/// Not read yet, as the sort was cancelled.
const UNREAD: u64 = u64::MAX - 1;
/// What folders' sizes and anything that couldn't be read are sorted by. They go last either way.
const NOTHING: u64 = u64::MAX;

/// The matches being sorted, spelled out while the index is locked. Folders are kept once each, as
/// matches crowd into a few, and strings are packed together, as separate ones take a few times the
/// room.
#[derive(Default)]
pub struct Matches {
    folders: String,
    /// Where each folder ends in `folders`.
    folder_ends: Vec<u32>,
    names: String,
    /// Each match's folder, where its name ends in `names`, and whether it's a folder.
    entries: Vec<(u32, u32, bool)>,
    total: usize,
}

impl Matches {
    /// Returns `None` if cancelled.
    pub fn spell(ranked: &Ranked, index: &Index, cancelled: &impl Fn() -> bool) -> Option<Self> {
        let mut matches = Self { entries: Vec::with_capacity(ranked.len()), total: ranked.total(), ..Self::default() };
        let mut seen = HashMap::new();
        for hits in ranked.spell(index, CHUNK) {
            if cancelled() {
                return None;
            }
            let first = matches.entries.is_empty();
            for hit in &hits {
                matches.push(hit, &mut seen);
            }
            if first {
                // Guessed from the first chunk, as doubling as it grows could take twice the room.
                let each = matches.names.len() / hits.len().max(1) + 2;
                matches.names.reserve(each * ranked.len().saturating_sub(hits.len()));
            }
            drop(hits);
            // What each chunk used is wedged between what keeps growing, so the heap can't reuse it
            // and would grow by 10 MB over 50,000 matches. Handing it back takes about a millisecond.
            release_memory();
        }
        matches.names.shrink_to_fit();
        matches.folders.shrink_to_fit();
        matches.folder_ends.shrink_to_fit();
        Some(matches)
    }

    /// `seen` finds folders by a hash of their text.
    fn push(&mut self, hit: &Hit, seen: &mut HashMap<u64, u32>) {
        let hash = BuildHasherDefault::<DefaultHasher>::default().hash_one(&hit.folder);
        let folder = match seen.get(&hash) {
            Some(&at) if self.folder(at as usize) == hit.folder => at,
            _ => {
                self.folders.push_str(&hit.folder);
                self.folder_ends.push(self.folders.len() as u32);
                let at = self.folder_ends.len() as u32 - 1;
                seen.insert(hash, at);
                at
            }
        };
        self.names.push_str(&hit.name);
        self.entries.push((folder, self.names.len() as u32, hit.is_dir));
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn folder(&self, at: usize) -> &str {
        let start = at.checked_sub(1).map_or(0, |before| self.folder_ends[before]) as usize;
        &self.folders[start..self.folder_ends[at] as usize]
    }

    /// Which folder, the name and whether it's a folder.
    fn get(&self, at: usize) -> (usize, &str, bool) {
        let start = at.checked_sub(1).map_or(0, |before| self.entries[before].1) as usize;
        let (folder, end, is_dir) = self.entries[at];
        (folder as usize, &self.names[start..end as usize], is_dir)
    }

    fn hit(&self, at: usize) -> Hit {
        let (folder, name, is_dir) = self.get(at);
        Hit { name: name.to_owned(), folder: self.folder(folder).to_owned(), is_dir }
    }

    fn path(&self, at: usize) -> String {
        let (folder, name, _) = self.get(at);
        let folder = self.folder(folder);
        let slash = if folder.ends_with('\\') { "" } else { "\\" };
        format!("{folder}{slash}{name}")
    }
}

/// How far a sort has got reading the disk.
#[derive(Default)]
pub struct Progress {
    done: AtomicUsize,
    of: AtomicUsize,
}

impl Progress {
    /// How many of how many matches have been read, while a sort is reading the disk.
    pub fn get(&self) -> Option<(usize, usize)> {
        let of = self.of.load(Relaxed);
        (of > 0).then(|| (self.done.load(Relaxed).min(of), of))
    }
}

/// Sizes and dates read lately, by folder and name, so sorting again or typing another letter
/// doesn't read them all from disk again.
pub struct Remembered {
    read: Mutex<HashMap<(u64, u64), Read>>,
    hasher: RandomState,
    started: Instant,
}

impl Default for Remembered {
    fn default() -> Self {
        Self { read: Mutex::default(), hasher: RandomState::new(), started: Instant::now() }
    }
}

impl Remembered {
    /// Paths are compared as Windows does, ignoring case and a trailing backslash.
    fn hash(&self, text: &str) -> u64 {
        let mut hasher = self.hasher.build_hasher();
        for c in text.trim_end_matches('\\').chars().flat_map(char::to_lowercase) {
            hasher.write_u32(c as u32);
        }
        hasher.finish()
    }

    /// Drops what was read in `folders`, whose children changed, and in or for `replaced`, which
    /// are paths that appeared and may be folders.
    pub fn forget<'a>(
        &self,
        folders: impl IntoIterator<Item = &'a String>,
        replaced: impl IntoIterator<Item = &'a String>,
    ) {
        let mut gone: HashSet<u64> = folders.into_iter().map(|folder| self.hash(folder)).collect();
        for path in replaced {
            gone.insert(self.hash(path));
            if let Some((parent, _)) = path.trim_end_matches('\\').rsplit_once('\\') {
                gone.insert(self.hash(parent));
            }
        }
        if gone.is_empty() {
            return;
        }
        let mut read = self.read.lock().unwrap();
        if !read.is_empty() {
            read.retain(|(folder, _), _| !gone.contains(folder));
        }
    }

    /// Drops everything, as nobody is looking.
    pub fn clear(&self) {
        *self.read.lock().unwrap() = HashMap::new();
    }

    fn now(&self) -> u32 {
        self.started.elapsed().as_secs() as u32
    }

    /// The size or date of each match, read on every search thread unless remembered, or `NOTHING`.
    fn numbers(
        &self,
        matches: &Matches,
        by: Order,
        progress: &Progress,
        cancelled: &(impl Fn() -> bool + Sync),
    ) -> Option<Vec<u64>> {
        let pick = |at: usize, (size, modified): Attributes| match by {
            _ if modified == UNREADABLE => NOTHING,
            Order::Size if matches.get(at).2 => NOTHING,
            Order::Size => size,
            _ => modified,
        };
        let folders: Vec<u64> = (0..matches.folder_ends.len()).map(|at| self.hash(matches.folder(at))).collect();
        let key = |at: usize| {
            let (folder, name, _) = matches.get(at);
            (folders[folder], self.hash(name))
        };
        let mut numbers = vec![NOTHING; matches.len()];
        let mut missing: Vec<u32> = Vec::new();
        {
            let read = self.read.lock().unwrap();
            let fresh = self.now().saturating_sub(TRUSTED_FOR.as_secs() as u32);
            for (at, number) in numbers.iter_mut().enumerate() {
                match read.get(&key(at)) {
                    Some(read) if read.at >= fresh => *number = pick(at, (read.size, read.modified)),
                    _ => missing.push(at as u32),
                }
            }
        }
        progress.done.store(matches.len() - missing.len(), Relaxed);
        progress.of.store(matches.len(), Relaxed);

        // Handed out a few at a time, and written in place.
        let mut found: Vec<Attributes> = vec![(0, UNREAD); missing.len()];
        let jobs = Mutex::new(missing.chunks(64).zip(found.chunks_mut(64)));
        std::thread::scope(|scope| {
            for _ in 0..threads() {
                scope.spawn(|| {
                    while !cancelled() {
                        let Some((ats, into)) = jobs.lock().unwrap().next() else { break };
                        for (&at, into) in ats.iter().zip(into) {
                            *into = attributes_of(&matches.path(at as usize)).unwrap_or((0, UNREADABLE));
                        }
                        progress.done.fetch_add(ats.len(), Relaxed);
                    }
                });
            }
        });

        let now = self.now();
        let mut read = self.read.lock().unwrap();
        if read.len() + missing.len() > REMEMBER_AT_MOST {
            let fresh = now.saturating_sub(TRUSTED_FOR.as_secs() as u32);
            read.retain(|_, read| read.at >= fresh);
            if read.len() + missing.len() > REMEMBER_AT_MOST {
                *read = HashMap::new();
            }
        }
        read.reserve(missing.len());
        // Kept even if cancelled, as the next search is likely to want them.
        for (at, (size, modified)) in missing.into_iter().map(|at| at as usize).zip(found) {
            if modified != UNREAD {
                numbers[at] = pick(at, (size, modified));
                read.insert(key(at), Read { size, modified, at: now });
            }
        }
        drop(read);
        if cancelled() { None } else { Some(numbers) }
    }
}

/// Orders the matches, keeping the best match first among equals, and spells out the first
/// `count`. Returns `None` if cancelled.
pub fn sort(
    matches: &Matches,
    sort: Sort,
    count: usize,
    remembered: &Remembered,
    progress: &Progress,
    cancelled: &(impl Fn() -> bool + Sync),
) -> Option<Found> {
    let flip = |order: Ordering| if sort.descending { order.reverse() } else { order };
    let mut order: Vec<u32> = (0..matches.len() as u32).collect();
    match sort.by {
        Order::Best => {}
        Order::Name => {
            let keys: Vec<(bool, Box<[u16]>)> = (0..matches.len())
                .map(|at| matches.get(at))
                .map(|(_, name, is_dir)| (!is_dir, wide(name).into()))
                .collect();
            order.sort_by(|&a, &b| flip(by_name(&keys[a as usize], &keys[b as usize])));
        }
        Order::Size | Order::Date => {
            let numbers = remembered.numbers(matches, sort.by, progress, cancelled);
            progress.of.store(0, Relaxed);
            let numbers = numbers?;
            order.sort_by(|&a, &b| by_number(numbers[a as usize], numbers[b as usize], sort.descending));
        }
    }
    let hits = order.into_iter().take(count).map(|at| matches.hit(at as usize)).collect();
    Some(Found { hits, total: matches.total })
}

/// Orders recent changes, which come newest first and already know their sizes. Dates are when
/// they changed, as that's what they show.
pub fn recent(items: &mut [Item], sort: Sort) {
    match sort.by {
        Order::Best => {}
        Order::Name => {
            let key = |item: &Item| (!item.hit.is_dir, wide(&item.hit.name).into_boxed_slice());
            let flip = |order: Ordering| if sort.descending { order.reverse() } else { order };
            items.sort_by(|a, b| flip(by_name(&key(a), &key(b))));
        }
        Order::Size => {
            let size = |item: &Item| if item.hit.is_dir { NOTHING } else { item.size };
            items.sort_by(|a, b| by_number(size(a), size(b), sort.descending));
        }
        Order::Date => items.sort_by(|a, b| by_number(a.changed, b.changed, sort.descending)),
    }
}

/// Folders first, then names as Explorer orders them, with numbers by value.
fn by_name((a_file, a): &(bool, Box<[u16]>), (b_file, b): &(bool, Box<[u16]>)) -> Ordering {
    // SAFETY: both are NUL-terminated.
    let by_name = || unsafe { StrCmpLogicalW(PCWSTR(a.as_ptr()), PCWSTR(b.as_ptr())) }.cmp(&0);
    a_file.cmp(b_file).then_with(by_name)
}

/// `NOTHING` goes last either way.
fn by_number(a: u64, b: u64, descending: bool) -> Ordering {
    match (a, b) {
        (NOTHING, NOTHING) => Ordering::Equal,
        (_, NOTHING) => Ordering::Less,
        (NOTHING, _) => Ordering::Greater,
        (a, b) if descending => b.cmp(&a),
        (a, b) => a.cmp(&b),
    }
}

fn attributes_of(path: &str) -> Option<Attributes> {
    let path = wide(&format!(r"\\?\{path}"));
    let mut data = WIN32_FILE_ATTRIBUTE_DATA::default();
    // SAFETY: `path` is NUL-terminated and `data` is the struct this info level fills.
    unsafe { GetFileAttributesExW(PCWSTR(path.as_ptr()), GetFileExInfoStandard, (&raw mut data).cast()) }.ok()?;
    let size = (data.nFileSizeHigh as u64) << 32 | data.nFileSizeLow as u64;
    let time = data.ftLastWriteTime;
    Some((size, (time.dwHighDateTime as u64) << 32 | time.dwLowDateTime as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(name: &str, is_dir: bool) -> Hit {
        Hit { name: name.to_owned(), folder: r"C:\nowhere".to_owned(), is_dir }
    }

    fn names(hits: &[Hit]) -> Vec<&str> {
        hits.iter().map(|hit| hit.name.as_str()).collect()
    }

    /// Sorts `hits` as the engine would have spelled them out.
    fn sorted(hits: &[Hit], how: Sort, remembered: &Remembered) -> Vec<Hit> {
        let mut matches = Matches::default();
        for hit in hits {
            matches.push(hit, &mut HashMap::new());
        }
        sort(&matches, how, usize::MAX, remembered, &Progress::default(), &|| false).unwrap().hits
    }

    #[test]
    fn names_go_folders_first_and_numbers_by_value() {
        let hits = [hit("b10.txt", false), hit("B2.txt", false), hit("zed", true), hit("a.txt", false)];
        let remembered = Remembered::default();
        let hits = sorted(&hits, Sort::first(Order::Name), &remembered);
        assert_eq!(names(&hits), ["zed", "a.txt", "B2.txt", "b10.txt"]);
        let hits = sorted(&hits, Sort::first(Order::Name).then(Order::Name), &remembered);
        assert_eq!(names(&hits), ["b10.txt", "B2.txt", "a.txt", "zed"]);
    }

    #[test]
    fn sizes_come_from_disk_and_folders_go_last() {
        let dir = std::env::temp_dir().join(format!("everywhere-sort-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        for (name, size) in [("small", 1), ("big", 3000), ("middle", 200)] {
            std::fs::write(dir.join(name), vec![0u8; size]).unwrap();
        }
        let folder = dir.to_str().unwrap().to_owned();
        let at = |name: &str, is_dir| Hit { name: name.to_owned(), folder: folder.clone(), is_dir };
        let hits = [at("folder", true), at("small", false), at("gone", false), at("big", false), at("middle", false)];
        let remembered = Remembered::default();
        let hits = sorted(&hits, Sort::first(Order::Size), &remembered);
        assert_eq!(names(&hits), ["big", "middle", "small", "folder", "gone"]);
        let hits = sorted(&hits, Sort::first(Order::Size).then(Order::Size), &remembered);
        assert_eq!(names(&hits), ["small", "middle", "big", "folder", "gone"]);

        // Remembered until its folder is said to have changed.
        std::fs::write(dir.join("small"), vec![0u8; 5000]).unwrap();
        let hits = sorted(&hits, Sort::first(Order::Size), &remembered);
        assert_eq!(names(&hits), ["big", "middle", "small", "folder", "gone"]);
        remembered.forget([&format!("{}\\", folder.to_uppercase())], []);
        let hits = sorted(&hits, Sort::first(Order::Size), &remembered);
        assert_eq!(names(&hits), ["small", "big", "middle", "folder", "gone"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn recent_changes_sort_by_what_they_show() {
        let item = |name: &str, is_dir, size, changed| Item {
            hit: hit(name, is_dir),
            changed,
            size,
            modified: 0,
            hidden: false,
        };
        let items =
            [item("b", false, 10, 3), item("dir", true, 0, 2), item("a10", false, 30, 1), item("a9", false, 20, 4)];
        let order = |how: Sort| {
            let mut items = items.clone();
            recent(&mut items, how);
            items.iter().map(|item| item.hit.name.clone()).collect::<Vec<_>>()
        };
        assert_eq!(order(Sort::default()), ["b", "dir", "a10", "a9"]);
        assert_eq!(order(Sort::first(Order::Name)), ["dir", "a9", "a10", "b"]);
        assert_eq!(order(Sort::first(Order::Size)), ["a10", "a9", "b", "dir"]);
        assert_eq!(order(Sort::first(Order::Size).then(Order::Size)), ["b", "a9", "a10", "dir"]);
        assert_eq!(order(Sort::first(Order::Date)), ["a9", "b", "dir", "a10"]);
    }

    #[test]
    fn picking_a_column_cycles_and_survives_saving() {
        let name = Sort::first(Order::Name);
        assert!(!name.descending && Sort::first(Order::Date).descending);
        assert_eq!(name.then(Order::Name).then(Order::Name), Sort::default());
        assert_eq!(name.then(Order::Size), Sort::first(Order::Size));
        for sort in [Sort::default(), name, name.then(Order::Name), Sort::first(Order::Date)] {
            assert_eq!(Sort::parse(&sort.id()), Some(sort));
        }
        assert_eq!(Sort::parse("sideways"), None);
    }
}
