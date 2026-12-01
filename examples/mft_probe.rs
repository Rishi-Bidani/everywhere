//! Measures what reading the MFT directly would gain, without installing or changing anything.
//!
//!     mft_probe <report file> C D E          needs to run elevated
//!     mft_probe <report file> volume.img     works on image files unelevated
//!
//! Opens volumes read-only, indexes them in memory and discards that. The report is the one file it
//! writes, must not exist yet, and holds timings and counts but no file names.

use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::time::Instant;

use everywhere::engine::release_memory;
use everywhere::index::{Children, Index, NONE};
use everywhere::ntfs::{Snapshot, Stats, Volume};
use everywhere::query::{Category, Query};
use everywhere::search::search;
use windows::Win32::System::ProcessStatus::*;
use windows::Win32::System::Threading::GetCurrentProcess;

const COUNTS: [&str; 15] = [
    "file:",
    "folder:",
    "notepad",
    "package.json",
    "ext:pdf",
    r"c:\",
    r"d:\",
    r"e:\",
    r"d:\development\",
    r"c:\windows\",
    r"c:\windows\winsxs\",
    r"c:\windows\system32\config\",
    r"c:\users\",
    r#""c:\program files\windowsapps\""#,
    r#""c:\system volume information\""#,
];

fn memory() -> (f64, f64) {
    let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = size_of_val(&m) as u32;
    // SAFETY: `m` is valid for `size` bytes.
    let _ = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut m).cast(), size) };
    (m.PrivateUsage as f64 / 1048576.0, m.PeakPagefileUsage as f64 / 1048576.0)
}

fn add_volume(index: &mut Index, root: &str, snapshot: Snapshot) -> io::Result<()> {
    let mut ids = vec![index.add_root(root)];
    snapshot.for_each_folder(|number, entries| {
        let Some(&id) = ids.get(number as usize).filter(|&&id| id != NONE) else { return };
        if entries.is_empty() {
            return;
        }
        let children: Children = entries.iter().map(|entry| (entry.name, entry.folder.is_some())).collect();
        let hash = index.hash_children(&children);
        for sub in index.set_children(id, &children, hash) {
            if let Some(child) = entries.get(sub.child).and_then(|entry| entry.folder) {
                if ids.len() <= child as usize {
                    ids.resize(child as usize + 1, NONE);
                }
                ids[child as usize] = sub.id;
            }
        }
    })
}

fn probe(index: &mut Index, target: &str, report: &mut String) -> io::Result<()> {
    let started = Instant::now();
    let is_drive = target.len() == 1;
    let (root, snapshot) = if is_drive {
        let letter = target.chars().next().unwrap_or_default().to_ascii_uppercase();
        (format!("{letter}:"), Snapshot::read(&Volume::open(letter)?)?)
    } else {
        ("X:".to_owned(), Snapshot::read(&std::fs::read(target)?)?)
    };
    let Stats { records, mft_bytes, fragments, folders, links, damaged, packed_bytes } = snapshot.stats();
    let read = started.elapsed();
    let after_read = memory();

    let started = Instant::now();
    add_volume(index, &root, snapshot)?;
    let build = started.elapsed();
    release_memory();

    let mb = |bytes: f64| bytes / 1048576.0;
    let _ = writeln!(report, "[{root}]");
    let _ = writeln!(report, "  MFT      {:.0} MB, {records} records, {fragments} fragments", mb(mft_bytes as f64));
    let _ = writeln!(report, "  found    {folders} folders, {links} names, {damaged} damaged records");
    let _ = writeln!(report, "  read     {read:.2?}, links packed in {:.1} MB", mb(packed_bytes as f64));
    let _ = writeln!(report, "  index    {build:.2?}");
    let _ = writeln!(report, "  memory   {:.1} MB after read, {:.1} MB after index", after_read.0, memory().0);
    Ok(())
}

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let (Some(path), targets) = (args.next(), args.collect::<Vec<_>>()) else {
        return Err(io::Error::other("usage: mft_probe <report file> <drive letters or images>"));
    };
    // create_new, so an elevated run can't be pointed at an existing file or link.
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;

    let mut report = String::new();
    let mut index = Index::default();
    index.begin_bulk();
    let started = Instant::now();
    for target in &targets {
        if let Err(error) = probe(&mut index, target, &mut report) {
            let _ = writeln!(report, "[{target}] failed: {error}");
        }
    }
    let total = started.elapsed();

    let merge = Instant::now();
    index.compact();
    release_memory();
    let _ = writeln!(report, "[total]");
    let _ = writeln!(report, "  time     {total:.2?}, plus {:.2?} to merge names", merge.elapsed());
    let _ = writeln!(report, "  items    {}", index.len());
    let _ = writeln!(report, "  index    {:.1} MB", index.heap_bytes() as f64 / 1048576.0);
    let (private, peak) = memory();
    let _ = writeln!(report, "  memory   {private:.1} MB private, {peak:.1} MB peak");
    let _ = writeln!(report, "[counts]");
    for text in COUNTS {
        if let Some(found) = search(&index, &Query::parse(text, Category::All), 1, &|| false) {
            let _ = writeln!(report, "  {:>9}  {text}", found.total);
        }
    }
    report.push_str("done\n");
    file.write_all(report.as_bytes())
}
