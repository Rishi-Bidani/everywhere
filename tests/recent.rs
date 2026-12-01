//! The recent list, against a real journal and real folders.

use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use everywhere::journal;
use everywhere::query::Category;
use everywhere::recent::{Follower, Recent, SETTLE, list, now, prune, sweep};

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("everywhere-recent-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        // Long form, as the journal reports paths that way.
        let long = std::fs::canonicalize(&path).unwrap();
        Self(PathBuf::from(long.to_str().unwrap().trim_start_matches(r"\\?\")))
    }

    /// Not noise, unlike the temp folder, so other programs' churn can't crowd it out.
    fn yours(name: &str) -> Self {
        let path = format!("{}/target/recent-{name}-{}", env!("CARGO_MANIFEST_DIR"), std::process::id());
        let path = PathBuf::from(path.replace('/', "\\"));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn path(&self, name: &str) -> String {
        self.0.join(name).to_str().unwrap().to_owned()
    }

    fn listed(&self, recent: &Mutex<Recent>, category: Category) -> Vec<String> {
        let under = self.0.to_str().unwrap();
        list(recent, category, true, usize::MAX)
            .into_iter()
            .filter(|item| item.hit.folder.starts_with(under))
            .map(|item| item.hit.name)
            .collect()
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn follows_writes_renames_and_deletes() {
    let folder = Folder::yours("follow");
    for name in ["edited.txt", "untouched.txt", "old name.png"] {
        std::fs::write(folder.path(name), "1").unwrap();
    }
    let drive = folder.0.to_str().unwrap()[..2].to_owned();
    let Some(position) = journal::position(&drive) else {
        eprintln!("skipped: {drive} has no change journal");
        return;
    };
    let recent = Mutex::new(Recent::default());
    recent.lock().unwrap().set_position(&drive, position);
    let pause = || std::thread::sleep(Duration::from_millis(40));
    let stop = AtomicBool::new(false);
    let mut follower = Follower::new(Duration::ZERO);

    // An edit changes no listing, so the index alone would never see it.
    std::fs::write(folder.path("edited.txt"), "22").unwrap();
    pause();
    std::fs::rename(folder.path("old name.png"), folder.path("new name.png")).unwrap();
    pause();
    std::fs::create_dir(folder.path("made")).unwrap();
    pause();
    follower.follow(&recent, &drive, &stop);

    assert_eq!(folder.listed(&recent, Category::All), ["new name.png", "edited.txt"]);
    assert_eq!(folder.listed(&recent, Category::Images), ["new name.png"]);
    assert_eq!(folder.listed(&recent, Category::Folders), ["made"]);

    pause();
    std::fs::write(folder.path("edited.txt"), "333").unwrap();
    pause();
    follower.follow(&recent, &drive, &stop);
    assert_eq!(folder.listed(&recent, Category::All), ["edited.txt", "new name.png"]);

    std::fs::remove_file(folder.path("edited.txt")).unwrap();
    assert_eq!(folder.listed(&recent, Category::All), ["new name.png"]);
}

#[test]
fn leaves_fresh_writes_and_unwanted_noise_unopened() {
    let (folder, temp) = (Folder::yours("settle"), Folder::new("settle"));
    let start = |folder: &Folder| {
        let drive = folder.0.to_str().unwrap()[..2].to_owned();
        let recent = Mutex::new(Recent::default());
        recent.lock().unwrap().set_position(&drive, journal::position(&drive)?);
        Some((recent, drive))
    };
    let (Some((waiting, drive)), Some((unwanted, temp_drive))) = (start(&folder), start(&temp)) else {
        eprintln!("skipped: the repo or temp drive has no change journal");
        return;
    };
    let stop = AtomicBool::new(false);
    std::fs::write(folder.path("fresh.txt"), "x").unwrap();
    std::fs::write(temp.path("noise.txt"), "x").unwrap();

    let mut follower = Follower::new(SETTLE);
    follower.follow(&waiting, &drive, &stop);
    assert!(folder.listed(&waiting, Category::All).is_empty(), "opened a file that was just written");

    std::thread::sleep(SETTLE + Duration::from_millis(500));
    follower.follow(&waiting, &drive, &stop);
    assert_eq!(folder.listed(&waiting, Category::All), ["fresh.txt"]);

    follower.follow(&unwanted, &temp_drive, &stop);
    assert!(temp.listed(&unwanted, Category::All).is_empty(), "opened noise nobody asked for");
}

#[test]
fn a_flood_does_not_push_out_other_categories_or_your_files() {
    let mut recent = Recent::default();
    let start = now() - 1_000_000;
    assert!(recent.add(r"Q:\work\report.pdf", start, false));
    for i in 0..5_000 {
        recent.add(&format!(r"Q:\work\code{i}.rs"), start + 1 + i, false);
        recent.add(&format!(r"Q:\Windows\log{i}.pdf"), start + 1 + i, false);
    }
    let folder = Folder::new("flood");
    let file = folder.path("recent.bin");
    recent.save(file.as_ref()).unwrap();
    let saved = std::fs::read(&file).unwrap();
    let has = |text: &str| saved.windows(text.len()).any(|part| part == text.as_bytes());
    assert!(has(r"Q:\work\report.pdf"));
    assert!(has(r"Q:\work\code4999.rs"));
    assert!(!has(r"Q:\work\code10.rs"));
    assert!(saved.len() < 100_000, "{} bytes", saved.len());
}

#[test]
fn refills_after_a_deleted_flood() {
    let folder = Folder::yours("refill");
    std::fs::write(folder.path("older.rs"), "x").unwrap();
    let recent = Mutex::new(Recent::default());
    let start = now() - 1_000_000;
    recent.lock().unwrap().add(&folder.path("older.rs"), start, false);
    for i in 0..1_000 {
        recent.lock().unwrap().add(&folder.path(&format!("flood{i}.rs")), start + 1 + i, false);
    }
    assert!(!recent.lock().unwrap().has_gaps());

    // None of the flood is on disk any more.
    prune(&recent);
    assert!(recent.lock().unwrap().has_gaps());
    assert!(folder.listed(&recent, Category::Code).is_empty());

    recent.lock().unwrap().refill();
    sweep(&recent, folder.0.to_str().unwrap(), &AtomicBool::new(false), || {});
    assert_eq!(folder.listed(&recent, Category::Code), ["older.rs"]);
}

#[test]
fn saves_and_rejects_damage() {
    let folder = Folder::new("saved");
    let (kept, file) = (folder.path("kept.md"), folder.path("recent.bin"));
    std::fs::write(&kept, "x").unwrap();
    let mut recent = Recent::default();
    recent.add(&kept, now(), false);
    recent.set_swept();
    recent.save(file.as_ref()).unwrap();

    let loaded = Recent::load(file.as_ref()).unwrap();
    assert!(loaded.swept());
    assert_eq!(folder.listed(&Mutex::new(loaded), Category::Documents), ["kept.md"]);

    let good = std::fs::read(&file).unwrap();
    for len in 0..good.len() {
        std::fs::write(&file, &good[..len]).unwrap();
        assert!(Recent::load(file.as_ref()).is_none(), "cut to {len}");
    }

    let mut remote = Recent::default();
    remote.add(r"\\server\share\x.txt", now(), false);
    remote.save(file.as_ref()).unwrap();
    assert!(Recent::load(file.as_ref()).is_none(), "a network path was accepted");
}

#[test]
fn sweeps_dates_from_disk() {
    // Not in the temp folder, which is noise and so never swept.
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("target/sweep-{}", std::process::id()));
    std::fs::create_dir_all(path.join("inner")).unwrap();
    let folder = Folder(PathBuf::from(path.to_str().unwrap().replace('/', "\\")));
    std::fs::write(folder.path("first.txt"), "").unwrap();
    std::thread::sleep(Duration::from_millis(40));
    std::fs::write(folder.path(r"inner\second.txt"), "").unwrap();

    let recent = Mutex::new(Recent::default());
    sweep(&recent, folder.0.to_str().unwrap(), &AtomicBool::new(false), || {});
    assert_eq!(folder.listed(&recent, Category::All), ["second.txt", "first.txt"]);
}
