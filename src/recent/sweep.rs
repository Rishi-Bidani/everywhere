//! Fills in history from the dates on disk, as a busy drive's journal only goes back hours.

use std::os::windows::fs::MetadataExt;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{Recent, is_noise};

/// How many folders to visit between calls to `pause`.
const PAUSE_EVERY: usize = 2048;

/// Reads the dates of everything that isn't noise below `root`. It is run once.
pub fn sweep(recent: &Mutex<Recent>, root: &str, stop: &AtomicBool, mut pause: impl FnMut()) {
    let mut folders = vec![root.to_owned()];
    let mut found = Vec::new();
    let mut visited = 0;
    while let Some(folder) = folders.pop() {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        let Ok(entries) = std::fs::read_dir(format!(r"\\?\{folder}")) else { continue };
        let slash = if folder.ends_with('\\') { "" } else { "\\" };
        // Neither call goes to the disk again: listing a folder returns both.
        for entry in entries.flatten() {
            let (Ok(kind), Ok(meta)) = (entry.file_type(), entry.metadata()) else { continue };
            let path = format!("{folder}{slash}{}", entry.file_name().to_string_lossy());
            let is_dir = kind.is_dir();
            if is_noise(&path, is_dir) {
                continue;
            }
            found.push((path.clone(), meta.last_write_time(), is_dir));
            // Links count as files here, so there are no loops.
            if is_dir {
                folders.push(path);
            }
        }
        {
            let mut recent = recent.lock().unwrap();
            for (path, time, is_dir) in found.drain(..) {
                recent.add(&path, time, is_dir);
            }
        }
        visited += 1;
        if visited % PAUSE_EVERY == 0 {
            pause();
        }
    }
}
