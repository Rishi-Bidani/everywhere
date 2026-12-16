//! The files that changed most recently.
//!
//! The index has no dates, as 3 million of them would cost over 10 MB. This keeps just the newest few
//! hundred of each category, apart for noise and for everything else, so neither crowds out the other.

mod follow;
mod noise;
mod saved;
mod sweep;

use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::os::windows::fs::MetadataExt;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub use follow::{Follower, SETTLE};
pub use noise::is_noise;
pub use sweep::sweep;

use crate::journal::Position;
use crate::query::Category;
use crate::search::Hit;

const BUCKETS: usize = Category::ALL.len() * 2;
const KEEP: usize = 400;
const KEEP_NOISE: usize = 150;
/// This many of your files gone, and what they pushed out is worth looking for on disk again.
const LOST_TOO_MANY: usize = 50;
/// How far past the limits it grows between trims.
const SLACK: usize = 256;
/// 1970 as a FILETIME, in 100 ns steps since 1601.
const UNIX_AS_FILETIME: u64 = 116_444_736_000_000_000;

pub fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    UNIX_AS_FILETIME + (since.as_nanos() / 100) as u64
}

fn keep(bucket: usize) -> usize {
    if bucket < Category::ALL.len() { KEEP } else { KEEP_NOISE }
}

struct Change {
    path: Box<str>,
    /// A FILETIME.
    time: u64,
    is_dir: bool,
    noise: bool,
    category: Category,
}

impl Change {
    fn bucket(&self) -> usize {
        self.category as usize + if self.noise { Category::ALL.len() } else { 0 }
    }
}

/// The hidden and system attributes.
const HIDDEN: u32 = 0x2 | 0x4;

/// A change that is still on disk.
#[derive(Debug, Clone)]
pub struct Item {
    pub hit: Hit,
    pub changed: u64,
    pub size: u64,
    pub modified: u64,
    /// Hidden or a protected system file.
    pub hidden: bool,
}

pub struct Recent {
    key: RandomState,
    /// By the hash of the lowercased path.
    changes: HashMap<u64, Change>,
    /// Each full bucket's oldest time. Anything older can't get in.
    floors: [u64; BUCKETS],
    trimmed_len: usize,
    positions: Vec<(String, Position)>,
    /// Whether older history was filled in from the dates on disk.
    swept: bool,
    /// How many of your files were deleted from the list since the last sweep.
    lost: usize,
    stamp: u64,
}

impl Default for Recent {
    fn default() -> Self {
        Self {
            key: RandomState::new(),
            changes: HashMap::new(),
            floors: [0; BUCKETS],
            trimmed_len: 0,
            positions: Vec::new(),
            swept: false,
            lost: 0,
            stamp: 0,
        }
    }
}

impl Recent {
    /// Returns whether it was kept.
    pub fn add(&mut self, path: &str, time: u64, is_dir: bool) -> bool {
        let Some((_, name)) = path.rsplit_once('\\').filter(|(_, name)| !name.is_empty()) else { return false };
        let category = if is_dir {
            Category::Folders
        } else {
            name.rsplit_once('.').map_or(Category::All, |(_, ext)| Category::of_extension(&ext.to_lowercase()))
        };
        // Some archives carry dates from the future, which would sit on top forever.
        let time = time.min(now());
        let change = Change { path: path.into(), time, is_dir, noise: is_noise(path, is_dir), category };
        if time < self.floors[change.bucket()] {
            return false;
        }
        let key = self.key.hash_one(path.to_lowercase());
        if self.changes.get(&key).is_some_and(|old| old.time > time) {
            return false;
        }
        self.changes.insert(key, change);
        self.stamp += 1;
        if self.changes.len() > self.trimmed_len + SLACK {
            self.trim();
        }
        true
    }

    fn trim(&mut self) {
        let mut buckets: [Vec<(u64, u64)>; BUCKETS] = Default::default();
        for (&key, change) in &self.changes {
            buckets[change.bucket()].push((change.time, key));
        }
        for (at, mut bucket) in buckets.into_iter().enumerate() {
            let keep = keep(at);
            if bucket.len() < keep {
                continue;
            }
            bucket.sort_unstable_by(|a, b| b.cmp(a));
            self.floors[at] = bucket[keep - 1].0;
            for (_, key) in &bucket[keep..] {
                self.changes.remove(key);
            }
        }
        self.trimmed_len = self.changes.len();
    }

    fn remove(&mut self, path: &str) {
        if let Some(change) = self.changes.remove(&self.key.hash_one(path.to_lowercase())) {
            self.floors[change.bucket()] = 0;
            self.lost += !change.noise as usize;
            self.trimmed_len = self.trimmed_len.min(self.changes.len());
            self.stamp += 1;
        }
    }

    pub fn position(&self, drive: &str) -> Option<Position> {
        self.positions.iter().find(|(name, _)| name == drive).map(|&(_, position)| position)
    }

    pub fn set_position(&mut self, drive: &str, position: Position) {
        match self.positions.iter_mut().find(|(name, _)| name == drive) {
            Some(slot) if slot.1 == position => return,
            Some(slot) => slot.1 = position,
            None => self.positions.push((drive.to_owned(), position)),
        }
        self.stamp += 1;
    }

    pub fn swept(&self) -> bool {
        self.swept
    }

    /// A flood that was then deleted leaves gaps where it pushed older files out.
    pub fn has_gaps(&self) -> bool {
        self.lost >= LOST_TOO_MANY
    }

    /// Asks for the dates on disk to be read again.
    pub fn refill(&mut self) {
        self.swept = false;
        self.lost = 0;
        self.stamp += 1;
    }

    pub fn set_swept(&mut self) {
        self.swept = true;
        self.stamp += 1;
    }

    /// Increases when anything that gets saved changes.
    pub fn save_stamp(&self) -> u64 {
        self.stamp
    }

    fn newest(&self, category: Category, noise: bool) -> Vec<(u64, Box<str>, bool)> {
        let mut newest: Vec<&Change> = self
            .changes
            .values()
            .filter(|change| noise || !change.noise)
            .filter(|change| match category {
                Category::All => !change.is_dir,
                _ => change.category == category,
            })
            .collect();
        newest.sort_unstable_by(|a, b| b.time.cmp(&a.time).then_with(|| a.path.cmp(&b.path)));
        newest.into_iter().map(|change| (change.time, change.path.clone(), change.is_dir)).collect()
    }
}

/// The newest `limit` changes that still exist, with noise only if asked for.
pub fn list(recent: &Mutex<Recent>, category: Category, noise: bool, limit: usize) -> Vec<Item> {
    let candidates = recent.lock().unwrap().newest(category, noise);
    // The disk is asked without holding the lock.
    let (mut items, mut gone) = (Vec::new(), Vec::new());
    for (changed, path, is_dir) in candidates {
        if items.len() == limit {
            break;
        }
        match std::fs::symlink_metadata(format!(r"\\?\{path}")) {
            Ok(meta) => {
                let Some((folder, name)) = path.rsplit_once('\\') else { continue };
                let folder = if folder.ends_with(':') { format!("{folder}\\") } else { folder.to_owned() };
                items.push(Item {
                    hit: Hit { name: name.to_owned(), folder, is_dir },
                    changed,
                    size: meta.file_size(),
                    modified: meta.last_write_time(),
                    hidden: meta.file_attributes() & HIDDEN != 0,
                });
            }
            // An unplugged drive's files are only out of sight.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && drive_is_present(&path) => gone.push(path),
            Err(_) => {}
        }
    }
    if !gone.is_empty() {
        let mut recent = recent.lock().unwrap();
        for path in gone {
            recent.remove(&path);
        }
    }
    items
}

/// Drops your files that are no longer on disk.
pub fn prune(recent: &Mutex<Recent>) {
    let paths: Vec<Box<str>> = {
        let recent = recent.lock().unwrap();
        recent.changes.values().filter(|change| !change.noise).map(|change| change.path.clone()).collect()
    };
    let is_gone = |path: &str| {
        let meta = std::fs::symlink_metadata(format!(r"\\?\{path}"));
        meta.is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) && drive_is_present(path)
    };
    let gone: Vec<Box<str>> = paths.into_iter().filter(|path| is_gone(path)).collect();
    let mut recent = recent.lock().unwrap();
    for path in gone {
        recent.remove(&path);
    }
}

fn drive_is_present(path: &str) -> bool {
    path.get(..2).is_some_and(|drive| std::path::Path::new(&format!("{drive}\\")).exists())
}
