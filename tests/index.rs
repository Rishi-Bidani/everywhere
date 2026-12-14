//! Checks the index against models of the truth: random edits, a real folder tree and bad files.

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicUsize};

use everywhere::index::{Children, DirId, Index};
use everywhere::query::{Category, Query};
use everywhere::scan::{Job, Scan};
use everywhere::search::search;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Child {
    name: String,
    is_dir: bool,
}

fn set(index: &mut Index, id: DirId, children: &[Child]) {
    let children: Children = children.iter().map(|c| (c.name.as_str(), c.is_dir)).collect();
    let hash = index.hash_children(&children);
    index.set_children(id, &children, hash);
}

struct Random(u64);

impl Random {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("everywhere-test-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn found(index: &Index, text: &str) -> BTreeSet<String> {
    let found = search(index, &Query::parse(text, Category::All), usize::MAX, &|| false).unwrap();
    assert_eq!(found.total, found.hits.len());
    found.hits.iter().map(|hit| hit.path()).collect()
}

fn child(name: &str, is_dir: bool) -> Child {
    Child { name: name.to_owned(), is_dir }
}

fn tree(files: &[&str], dirs: &[&str]) -> Index {
    let mut index = Index::default();
    let root = index.add_root("C:");
    let mut children: Vec<Child> =
        files.iter().map(|f| child(f, false)).chain(dirs.iter().map(|d| child(d, true))).collect();
    children.sort();
    set(&mut index, root, &children);
    index
}

/// Thousands of rewrites, large enough to seal, split, empty and reuse blocks.
#[test]
fn random_edits_match_a_model() {
    let temp = TempDir::new("edits");
    for seed in 1..=12u64 {
        let mut random = Random(seed * 0x9e37_79b9);
        let mut index = Index::default();
        index.add_root("C:");
        let mut model: BTreeSet<(String, bool)> = BTreeSet::new();

        for step in 0..500 {
            let dirs: Vec<String> =
                std::iter::once("C:\\".to_owned()).chain(model.iter().filter(|e| e.1).map(|e| e.0.clone())).collect();
            let folder = &dirs[random.below(dirs.len())];
            let prefix = if folder.ends_with('\\') { folder.clone() } else { format!("{folder}\\") };

            let huge = random.below(80) == 0;
            let count = if huge { 8000 } else { random.below(120) };
            let mut children: Vec<Child> = (0..count)
                .map(|i| {
                    if i < 6 && random.below(2) == 0 {
                        child(&format!("Dir{i}"), true)
                    } else {
                        child(&format!("File-{i}-{}-Ü.txt", random.below(3)), false)
                    }
                })
                .collect();
            children.sort();

            let kept: BTreeSet<String> =
                children.iter().filter(|c| c.is_dir).map(|c| format!("{prefix}{}\\", c.name)).collect();
            model.retain(|(path, _)| match path.strip_prefix(&prefix) {
                None => true,
                Some(rest) => match rest.split_once('\\') {
                    None => false,
                    Some((top, _)) => kept.contains(&format!("{prefix}{top}\\")),
                },
            });
            model.extend(children.iter().map(|c| (format!("{prefix}{}", c.name), c.is_dir)));

            let id = index.resolve(folder).unwrap_or_else(|| panic!("seed {seed} step {step}: lost {folder}"));
            set(&mut index, id, &children);
            index.recycle();
            assert_eq!(index.len(), model.len(), "seed {seed} step {step}");

            if step % 100 == 99 {
                // Saved both with and without merged names.
                if step % 200 == 99 {
                    index.compact();
                }
                let file = temp.0.join("index.bin");
                index.save(&file).unwrap();
                index = Index::load(&file).unwrap();

                let folders = model.iter().filter(|e| e.1).map(|e| e.0.clone()).collect();
                assert_eq!(found(&index, "folder:"), folders);
                let files = model.iter().filter(|e| !e.1).map(|e| e.0.clone()).collect();
                assert_eq!(found(&index, "file:"), files);
                let twos = model.iter().filter(|e| e.0.ends_with("-2-Ü.txt")).map(|e| e.0.clone()).collect();
                assert_eq!(found(&index, "-2-ü"), twos);
            }
        }
    }
}

#[test]
fn follows_a_real_folder_through_changes() {
    let temp = TempDir::new("disk");
    let root = temp.0.join("root");
    for dir in ["a\\b\\c", "empty", "Ünïcode 🦀", "doomed\\deep"] {
        std::fs::create_dir_all(root.join(dir)).unwrap();
    }
    for file in ["top.txt", "a\\b\\c\\leaf.PDF", "Ünïcode 🦀\\naïve.md", "doomed\\deep\\x"] {
        std::fs::write(root.join(file), "").unwrap();
    }

    let mut index = Index::default();
    index.add_root(root.to_str().unwrap());
    let index = RwLock::new(index);
    let rescan = || {
        let roots = index.read().unwrap().roots();
        let jobs = roots.into_iter().map(|(id, path)| Job { id, path }).collect();
        let (stop, visited) = (AtomicBool::new(false), AtomicUsize::new(0));
        Scan { index: &index, stop: &stop, visited: &visited, threads: 4, background: false, deep: true }.run(jobs);
        index.write().unwrap().recycle();
    };
    let on_disk = || {
        let mut all = BTreeSet::new();
        let mut pending = vec![root.clone()];
        while let Some(dir) = pending.pop() {
            for entry in std::fs::read_dir(dir).unwrap().flatten() {
                all.insert(entry.path().to_string_lossy().into_owned());
                if entry.file_type().unwrap().is_dir() {
                    pending.push(entry.path());
                }
            }
        }
        all
    };
    let indexed = || {
        let index = index.read().unwrap();
        found(&index, "file:").into_iter().chain(found(&index, "folder:")).collect::<BTreeSet<_>>()
    };

    rescan();
    assert_eq!(indexed(), on_disk());

    std::fs::remove_dir_all(root.join("doomed")).unwrap();
    std::fs::rename(root.join("a\\b"), root.join("moved")).unwrap();
    std::fs::rename(root.join("top.txt"), root.join("TOP.txt")).unwrap();
    std::fs::create_dir_all(root.join("new\\er\\est")).unwrap();
    rescan();
    assert_eq!(indexed(), on_disk());
}

#[test]
fn query_syntax() {
    let index = tree(
        &["Annual Report 2025.pdf", "report.docx", "photo.PNG", "notes.txt", "École.txt", "a(1).jpg", "報告.pdf"],
        &["Reports", "archive.zip"],
    );
    let count = |text: &str| found(&index, text).len();
    for (text, expected) in [
        ("report", 3),
        ("REPORT", 3),
        ("report 2025", 1),
        ("\"annual report\"", 1),
        ("report !annual", 2),
        ("*.pdf", 2),
        ("ph?to.*", 1),
        ("ext:png,jpg", 2),
        ("ext:pdf", 2),
        ("folder:", 2),
        ("folder:report", 1),
        ("file:report", 2),
        ("école", 1),
        ("報告", 1),
        ("c:\\", 9),
        ("c:/rep", 2),
        ("(1)", 1),
        ("ext:zip", 0),
        ("", 0),
        ("nothing-like-this", 0),
    ] {
        assert_eq!(count(text), expected, "query {text:?}");
    }
}

#[test]
fn better_matches_rank_first() {
    let index = tree(&["my notepad.txt", "xnotepad", "notepad.exe", "notepad-plus.zip"], &["notepad"]);
    let found = search(&index, &Query::parse("notepad", Category::All), 10, &|| false).unwrap();
    let names: Vec<&str> = found.hits.iter().map(|h| h.name.as_str()).collect();
    assert_eq!(names, ["notepad.exe", "notepad", "notepad-plus.zip", "my notepad.txt", "xnotepad"]);

    let top = search(&index, &Query::parse("notepad", Category::All), 2, &|| false).unwrap();
    assert_eq!((top.total, top.hits.len(), top.hits[0].name.as_str()), (5, 2, "notepad.exe"));
}

#[test]
fn searches_stay_inside_a_folder() {
    let mut index = tree(&["report.txt"], &["work", "home"]);
    let work = index.resolve(r"C:\work").unwrap();
    set(&mut index, work, &[child("report.pdf", false), child("old", true)]);
    let old = index.resolve(r"C:\work\old").unwrap();
    set(&mut index, old, &[child("report-2019.pdf", false)]);
    let home = index.resolve(r"C:\home").unwrap();
    set(&mut index, home, &[child("report.doc", false)]);

    let inside = |folder: &str, text: &str| -> BTreeSet<String> {
        let query = Query::parse(text, Category::All).within(index.resolve(folder).unwrap());
        search(&index, &query, usize::MAX, &|| false).unwrap().hits.iter().map(|hit| hit.path()).collect()
    };
    let expected = [r"C:\work\report.pdf", r"C:\work\old\report-2019.pdf"];
    assert_eq!(inside(r"C:\work", "report"), expected.map(str::to_owned).into());
    assert_eq!(inside(r"C:\home", "report").len(), 1);
    assert_eq!(inside("C:", "report").len(), 4);
    assert_eq!(found(&index, "report").len(), 4);

    let mut counts = index.subfolder_counts(index.resolve("C:").unwrap());
    counts.sort();
    assert_eq!(counts, [("home".to_owned(), 1), ("work".to_owned(), 2)]);
}

#[test]
fn damaged_index_files_are_rejected() {
    let temp = TempDir::new("damage");
    let file = temp.0.join("index.bin");
    tree(&["one.txt", "two.txt"], &["three"]).save(&file).unwrap();
    let good = std::fs::read(&file).unwrap();
    for at in 0..good.len() {
        let mut bad = good.clone();
        bad[at] ^= 0x55;
        std::fs::write(&file, &bad).unwrap();
        assert!(Index::load(&file).is_err(), "accepted damage at byte {at}");
        std::fs::write(&file, &good[..at]).unwrap();
        assert!(Index::load(&file).is_err(), "accepted truncation at byte {at}");
    }
}

#[test]
fn compaction_merges_names_and_changes_no_results() {
    let mut index = tree(&["same.txt"], &["a", "b", "c"]);
    for path in [r"C:\a", r"C:\b", r"C:\c"] {
        let id = index.resolve(path).unwrap();
        let mut children: Vec<Child> = (0..3000).map(|i| child(&format!("shared-{i}.dll"), false)).collect();
        children.push(child("same.txt", false));
        children.sort();
        set(&mut index, id, &children);
    }
    let before = (found(&index, "shared"), found(&index, "same"), index.heap_bytes());
    index.compact();
    assert_eq!(found(&index, "shared"), before.0);
    assert_eq!(found(&index, "same"), before.1);
    assert_eq!((before.0.len(), before.1.len()), (9000, 4));
    assert!(index.heap_bytes() <= before.2);
}

#[test]
fn path_patterns() {
    let mut index = tree(&["main.rs"], &["src", "docs"]);
    let src = index.resolve(r"C:\src").unwrap();
    set(&mut index, src, &[child("bin", true), child("main.rs", false)]);
    let bin = index.resolve(r"C:\src\bin").unwrap();
    set(&mut index, bin, &[child("tool.rs", false)]);
    for (text, expected) in [
        (r"src\main", 1),
        (r"src\", 3),
        (r"src\*.rs", 2),
        (r"src\*\tool", 1),
        (r"src\b?n\", 1),
        (r"c:\src", 4),
        (r"rs !src\", 1),
        (r"\\nothing", 0),
        (r"a\b\c\d\e\f\g\h\i\j\k\l\m\n\o\p\q\r\s\t", 0),
    ] {
        assert_eq!(found(&index, text).len(), expected, "query {text:?}");
    }
}
