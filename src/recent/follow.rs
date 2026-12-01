//! Feeds the list from the change journal.
//!
//! Learning a name means opening the file, and Windows won't rename a folder while anything inside
//! it is open. So files are opened as little and as late as possible, or this would break installers
//! and builds, which write a folder and then rename it into place.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use super::{Recent, is_noise, now};
use crate::journal::{self, Volume, Write};

/// How long after a write a file is left alone. Write-then-rename is usually over well within it.
pub const SETTLE: Duration = Duration::from_secs(3);
/// The most turned into paths from each 256 KB of journal.
const RESOLVE: usize = 300;
const RESOLVE_NOISE: usize = 60;
const REMEMBER_FOLDERS: usize = 8192;

pub struct Follower {
    /// Noise is only opened while someone is looking at it.
    noise: bool,
    settle: u64,
    /// Whether each folder is noise, or `None` if it's gone. Ids are never reused as they stand.
    folders: HashMap<(String, u64), Option<bool>>,
}

impl Follower {
    pub fn new(settle: Duration) -> Self {
        Self { noise: false, settle: (settle.as_nanos() / 100) as u64, folders: HashMap::new() }
    }

    /// When noise starts being wanted, what the journal still holds of it is added.
    /// Returns whether the list changed.
    pub fn want_noise(&mut self, recent: &Mutex<Recent>, drives: &[String], wanted: bool, stop: &AtomicBool) -> bool {
        let starts = wanted && !self.noise;
        self.noise = wanted;
        let mut changed = false;
        if starts {
            for drive in drives {
                journal::writes(drive, None, self.settled_by(), |volume, writes, _| {
                    changed |= self.add(recent, drive, volume, writes, 0);
                    !stop.load(Ordering::Relaxed)
                });
            }
        }
        changed
    }

    /// Adds what was written on `drive` since last time, or since the journal begins.
    /// Returns whether the list changed.
    pub fn follow(&mut self, recent: &Mutex<Recent>, drive: &str, stop: &AtomicBool) -> bool {
        let from = recent.lock().unwrap().position(drive);
        let mut changed = false;
        journal::writes(drive, from, self.settled_by(), |volume, writes, reached| {
            changed |= self.add(recent, drive, volume, writes, RESOLVE);
            // Only once added, so stopping midway replays rather than skips.
            recent.lock().unwrap().set_position(drive, reached);
            !stop.load(Ordering::Relaxed)
        });
        changed
    }

    fn settled_by(&self) -> u64 {
        now().saturating_sub(self.settle)
    }

    fn add(
        &mut self,
        recent: &Mutex<Recent>,
        drive: &str,
        volume: &Volume,
        mut writes: Vec<Write>,
        limit: usize,
    ) -> bool {
        writes.sort_unstable_by_key(|write| std::cmp::Reverse(write.time));
        let (mut left, mut left_noise) = (limit, if self.noise { RESOLVE_NOISE } else { 0 });
        let mut found = Vec::new();
        for write in writes {
            if left == 0 && left_noise == 0 {
                break;
            }
            if self.folders.len() >= REMEMBER_FOLDERS {
                self.folders.clear();
            }
            // The folder says whether it's noise without opening the file, and many files share one.
            let folder = self.folders.entry((drive.to_owned(), write.parent)).or_insert_with(|| {
                let path = volume.path_of(write.parent)?;
                Some(is_noise(&path, true))
            });
            let Some(noise) = *folder else { continue };
            let left = if noise { &mut left_noise } else { &mut left };
            if *left > 0 {
                *left -= 1;
                found.extend(volume.path_of(write.file).map(|path| (path, write.time, write.is_dir)));
            }
        }
        let mut recent = recent.lock().unwrap();
        found.into_iter().fold(false, |changed, (path, time, is_dir)| recent.add(&path, time, is_dir) || changed)
    }
}
