//! Live updates against a real filesystem: after any mix of operations, the index must equal a
//! fresh scan. Folder swaps matter most, as they leave the parent's listing identical.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use everywhere::index::Index;
use everywhere::journal::{self, Position, Progress};
use everywhere::query::{Category, Query};
use everywhere::scan::{Job, Scan};
use everywhere::search::search;
use everywhere::update::apply;
use everywhere::watch::{Changes, Pending, watch};

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

struct Tree {
    root: PathBuf,
    index: RwLock<Index>,
}

impl Drop for Tree {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn scan(index: &RwLock<Index>) {
    let jobs = index.read().unwrap().roots().into_iter().map(|(id, path)| Job { id, path }).collect();
    let (stop, visited) = (AtomicBool::new(false), AtomicUsize::new(0));
    Scan { index, stop: &stop, visited: &visited, threads: 2, background: false, deep: true }.run(jobs);
    index.write().unwrap().recycle();
}

fn contents(index: &RwLock<Index>) -> BTreeSet<(String, bool)> {
    let index = index.read().unwrap();
    ["file:", "folder:"]
        .into_iter()
        .flat_map(|q| search(&index, &Query::parse(q, Category::All), usize::MAX, &|| false).unwrap().hits)
        .map(|hit| (hit.path(), hit.is_dir))
        .collect()
}

impl Tree {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("everywhere-live-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        // Long form, as the journal reports paths that way.
        let long = std::fs::canonicalize(&root).unwrap();
        let root = PathBuf::from(long.to_str().unwrap().trim_start_matches(r"\\?\"));
        let mut index = Index::default();
        index.add_root(root.to_str().unwrap());
        Self { root, index: RwLock::new(index) }
    }

    fn truth(&self) -> BTreeSet<(String, bool)> {
        let mut fresh = Index::default();
        fresh.add_root(self.root.to_str().unwrap());
        let fresh = RwLock::new(fresh);
        scan(&fresh);
        contents(&fresh)
    }

    fn drive(&self) -> String {
        self.root.to_str().unwrap()[..2].to_owned()
    }

    fn apply(&self, mut pending: Pending) {
        // The journal covers the whole drive, and this index only the test folder.
        let root = self.root.to_str().unwrap();
        pending.folders.retain(|path| path.starts_with(root));
        pending.replaced.retain(|path| path.starts_with(root));
        apply(&self.index, &AtomicBool::new(false), &AtomicUsize::new(0), &pending);
    }

    fn follow_journal(&self, from: Position) -> Position {
        let mut pending = Pending::default();
        let Progress::UpTo(next) = journal::read(&self.drive(), from, u64::MAX, &mut pending) else {
            panic!("journal lost")
        };
        self.apply(pending);
        next
    }

    fn assert_current(&self, context: &str) {
        let (indexed, truth) = (contents(&self.index), self.truth());
        let missing: Vec<_> = truth.difference(&indexed).take(6).collect();
        let stale: Vec<_> = indexed.difference(&truth).take(6).collect();
        assert!(missing.is_empty() && stale.is_empty(), "{context}: missing {missing:?}, stale {stale:?}");
    }
}

fn folders(root: &Path) -> Vec<PathBuf> {
    let mut all = vec![root.to_owned()];
    let mut at = 0;
    while at < all.len() {
        let mut below: Vec<PathBuf> = std::fs::read_dir(&all[at])
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .collect();
        below.sort();
        all.extend(below);
        at += 1;
    }
    all
}

/// One random operation. Failures, like moving a folder into itself, are simply no-ops.
fn mutate(root: &Path, random: &mut Random) {
    // Few names, so deleting and reusing the same one happens constantly.
    const NAMES: [&str; 8] = ["dist", "Dist", "dist.new", "src", "a", "b", "Ü 🦀", "node_modules"];
    let all = folders(root);
    let here = &all[random.below(all.len())];
    let there = &all[random.below(all.len())];
    let name = NAMES[random.below(NAMES.len())];
    let file = format!("{name}{}.txt", random.below(5));
    match random.below(14) {
        0..=2 => drop(std::fs::write(here.join(file), "x")),
        3 | 4 => {
            let _ = std::fs::create_dir(here.join(name));
            let _ = std::fs::write(here.join(name).join(file), "x");
        }
        5 => drop(std::fs::remove_file(here.join(file))),
        6 if here != root => drop(std::fs::remove_dir_all(here)),
        7 | 8 if here != root => drop(std::fs::rename(here, there.join(name))),
        9 | 10 if here != root && there != root && !here.starts_with(there) && !there.starts_with(here) => {
            // The swap: two folders trade places and neither parent's listing changes.
            let aside = root.join("swap-in-progress");
            if std::fs::rename(here, &aside).is_ok() {
                if std::fs::rename(there, here).is_ok() {
                    let _ = std::fs::rename(&aside, there);
                } else {
                    let _ = std::fs::rename(&aside, here);
                }
            }
        }
        11 if here != root => {
            // Deleted and recreated empty under the same name.
            let _ = std::fs::remove_dir_all(here);
            let _ = std::fs::create_dir(here);
        }
        12 => drop(std::fs::hard_link(here.join(&file), there.join(format!("link-{file}")))),
        13 => drop(std::fs::rename(here.join(&file), there.join(file.to_uppercase()))),
        _ => {}
    }
}

#[test]
fn journal_matches_a_fresh_scan_after_random_changes() {
    let tree = Tree::new("journal");
    let Some(mut at) = journal::position(&tree.drive()) else {
        eprintln!("skipped: the temp drive has no change journal");
        return;
    };
    scan(&tree.index);
    for seed in 1..=5u64 {
        let mut random = Random(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        for round in 0..120 {
            // From one change at a time up to what piles up while the app is closed.
            let changes = [1, 1, 2, 3, 8, 30][random.below(6)];
            for _ in 0..changes {
                mutate(&tree.root, &mut random);
            }
            at = tree.follow_journal(at);
            tree.assert_current(&format!("seed {seed} round {round}"));
        }
    }
}

#[test]
fn journal_sees_a_folder_swap() {
    let tree = Tree::new("swap");
    let root = &tree.root;
    for (dir, file) in [("dist", "old.txt"), ("dist.new", "new.txt")] {
        std::fs::create_dir_all(root.join(dir).join("sub")).unwrap();
        std::fs::write(root.join(dir).join("sub").join(file), "x").unwrap();
    }
    scan(&tree.index);
    let Some(at) = journal::position(&tree.drive()) else { return };
    std::fs::rename(root.join("dist"), root.join("dist.old")).unwrap();
    std::fs::rename(root.join("dist.new"), root.join("dist")).unwrap();
    tree.follow_journal(at);
    tree.assert_current("folder swap");
}

#[test]
fn journal_reports_when_it_lost_changes() {
    let drive = std::env::temp_dir().to_str().unwrap()[..2].to_owned();
    let Some(at) = journal::position(&drive) else { return };
    for bad in
        [Position { journal: at.journal ^ 1, ..at }, Position { next: u64::MAX / 2, ..at }, Position { next: 1, ..at }]
    {
        assert_eq!(journal::read(&drive, bad, u64::MAX, &mut Pending::default()), Progress::Lost);
    }
}

#[test]
fn watcher_matches_a_fresh_scan_after_random_changes() {
    let tree = Tree::new("watcher");
    let changes = Arc::new(Changes::default());
    let (root, sink) = (tree.root.to_str().unwrap().to_owned(), changes.clone());
    // Ends when the test process does.
    std::thread::spawn(move || watch(&root, &sink));
    std::thread::sleep(Duration::from_millis(300));
    scan(&tree.index);

    let mut random = Random(0xd1b5_4a32_d192_ed03);
    for round in 0..120 {
        for _ in 0..[1, 1, 2, 5, 20][random.below(5)] {
            mutate(&tree.root, &mut random);
        }
        // Events arrive on another thread, so allow them a moment.
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            std::thread::sleep(Duration::from_millis(40));
            let pending = std::mem::take(&mut *changes.pending.lock().unwrap());
            tree.apply(pending);
            if contents(&tree.index) == tree.truth() || Instant::now() > deadline {
                break;
            }
        }
        tree.assert_current(&format!("round {round}"));
    }
}
