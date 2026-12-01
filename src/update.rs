//! Brings the index up to date with a batch of changes, from the journal or from the watcher.
//!
//! Changes only ever say where to look. What is written to the index is what the disk holds at that
//! path, so stale or repeated changes are harmless and a batch can safely be replayed.

use std::collections::BTreeSet;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicUsize};

use crate::index::Index;
use crate::scan::{Job, Scan, is_folder};
use crate::watch::Pending;

/// Returns the folders that couldn't be read and should be tried again.
pub fn apply(index: &RwLock<Index>, stop: &AtomicBool, visited: &AtomicUsize, pending: &Pending) -> Vec<String> {
    let mut failed = Vec::new();
    let mut refresh = |path: &str, deep: bool| {
        let id = index.read().unwrap().resolve(path);
        if let Some(id) = id {
            let scan = Scan { index, stop, visited, threads: 1, background: false, deep };
            failed.extend(scan.run(vec![Job { id, path: path.to_owned() }]));
        }
    };

    // Sorted, so a new parent is indexed before anything inside it is looked up.
    for path in &pending.folders {
        refresh(path, false);
    }
    for path in outermost(&pending.replaced) {
        // The watcher can't tell files from folders. Checking is much cheaper than resolving.
        if is_folder(path) {
            refresh(path, true);
        }
    }

    let mut index = index.write().unwrap();
    index.recycle();
    index.forget_recent();
    failed
}

/// Drops paths inside others in the set, as a deep refresh covers them.
fn outermost(paths: &BTreeSet<String>) -> Vec<&str> {
    paths
        .iter()
        .filter(|path| {
            !path.match_indices('\\').any(|(at, _)| {
                // `C:\x` is inside `C:\` as well as `C:`.
                paths.contains(&path[..at]) || (at + 1 < path.len() && paths.contains(&path[..=at]))
            })
        })
        .map(String::as_str)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_replacements_collapse() {
        let paths: BTreeSet<String> = [r"C:\a", r"C:\a b", r"C:\a\b", r"C:\a\b\c", r"C:\ab", r"D:\", r"D:\x"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        assert_eq!(outermost(&paths), [r"C:\a", r"C:\a b", r"C:\ab", r"D:\"]);
    }
}
