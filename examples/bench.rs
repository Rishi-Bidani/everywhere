//! Indexes every fixed drive and reports speed and memory.
//!
//!     cargo run --release --example bench -- <index file> [queries...]

use std::path::PathBuf;
use std::sync::RwLock;
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::time::Instant;

use everywhere::index::Index;
use everywhere::query::{Category, Query};
use everywhere::scan::{Job, Scan, fixed_drives};
use everywhere::search::search;
use windows::Win32::System::ProcessStatus::*;
use windows::Win32::System::Threading::GetCurrentProcess;

fn memory() -> String {
    let mut m = PROCESS_MEMORY_COUNTERS_EX::default();
    let size = size_of_val(&m) as u32;
    // SAFETY: `m` is valid for `size` bytes.
    unsafe { GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut m).cast(), size) }.unwrap();
    let mb = |n: usize| n as f64 / 1048576.0;
    format!("private {:.1} MB, peak {:.1} MB", mb(m.PrivateUsage), mb(m.PeakPagefileUsage))
}

fn main() {
    let mut args = std::env::args().skip(1);
    let file = PathBuf::from(args.next().expect("usage: bench <index file> [queries...]"));
    let queries: Vec<String> = args.collect();

    let started = Instant::now();
    let (mut index, fresh) = match Index::load(&file) {
        Ok(index) => (index, false),
        Err(_) => (Index::default(), true),
    };
    println!("load: {:?}, {} items, {}", started.elapsed(), index.len(), memory());

    if fresh {
        index.begin_bulk();
        let jobs = fixed_drives()
            .into_iter()
            .map(|drive| Job { id: index.add_root(&drive), path: format!("{drive}\\") })
            .collect();
        let shared = RwLock::new(index);
        let visited = AtomicUsize::new(0);
        let started = Instant::now();
        Scan {
            index: &shared,
            stop: &AtomicBool::new(false),
            visited: &visited,
            threads: 8,
            background: false,
            deep: true,
        }
        .run(jobs);
        println!("scan: {:?}, {} folders, {}", started.elapsed(), visited.into_inner(), memory());
        index = shared.into_inner().unwrap();
        println!("before compaction: {:.1} MB", index.heap_bytes() as f64 / 1048576.0);
        index.compact();
        index.save(&file).unwrap();
    }
    println!("index: {} items in {:.1} MB, {}", index.len(), index.heap_bytes() as f64 / 1048576.0, memory());

    for text in queries {
        let query = Query::parse(&text, Category::All);
        let mut times = Vec::new();
        let mut total = 0;
        for _ in 0..21 {
            let started = Instant::now();
            total = search(&index, &query, 1000, &|| false).unwrap().total;
            times.push(started.elapsed());
        }
        times.sort();
        println!("{text:>24}: median {:>9.2?}  worst {:>9.2?}  {total} matches", times[10], times[20]);
    }
    println!("after searches: {}", memory());
}
