//! Orders matches by name, size or date instead of by how well they match.
//!
//! The index holds names only, so sizes and dates are read from disk for every match being sorted.
//! `GetFileAttributesExW` reads them without opening the file, so it can't hold up a rename.

use std::cmp::Ordering;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use windows::Win32::Storage::FileSystem::{GetFileAttributesExW, GetFileExInfoStandard, WIN32_FILE_ATTRIBUTE_DATA};
use windows::Win32::UI::Shell::StrCmpLogicalW;
use windows::core::PCWSTR;

use crate::index::Index;
use crate::scan::wide;
use crate::search::{Hit, Ranked, threads};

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

enum Key {
    /// Folders first, then names as Explorer orders them, with numbers by value.
    Name(bool, Box<[u16]>),
    /// `None` for folders' sizes and anything that couldn't be read, which go last either way.
    Number(Option<u64>),
}

/// Sorts the matches, keeping the best match first among equals. Returns false if cancelled.
pub fn sort(ranked: &mut Ranked, index: &Index, sort: Sort, cancelled: &(impl Fn() -> bool + Sync)) -> bool {
    sort.by == Order::Best
        || ranked.sort_by(index, |hits| keys(hits, sort.by, cancelled), |a, b| compare(a, b, sort.descending))
}

fn keys(hits: &[Hit], by: Order, cancelled: &(impl Fn() -> bool + Sync)) -> Option<Vec<Key>> {
    if by == Order::Name {
        return Some(hits.iter().map(|hit| Key::Name(!hit.is_dir, wide(&hit.name).into())).collect());
    }
    let read = attributes(hits, cancelled)?;
    let pick = |(hit, read): (&Hit, Option<Attributes>)| match by {
        Order::Size => read.filter(|_| !hit.is_dir).map(|(size, _)| size),
        _ => read.map(|(_, modified)| modified),
    };
    Some(hits.iter().zip(read).map(pick).map(Key::Number).collect())
}

fn compare(a: &Key, b: &Key, descending: bool) -> Ordering {
    let flip = |order: Ordering| if descending { order.reverse() } else { order };
    match (a, b) {
        (Key::Name(a_file, a), Key::Name(b_file, b)) => {
            // SAFETY: both are NUL-terminated.
            let by_name = || unsafe { StrCmpLogicalW(PCWSTR(a.as_ptr()), PCWSTR(b.as_ptr())) }.cmp(&0);
            flip(a_file.cmp(b_file).then_with(by_name))
        }
        (Key::Number(a), Key::Number(b)) => match (a, b) {
            (Some(a), Some(b)) => flip(a.cmp(b)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        },
        _ => Ordering::Equal,
    }
}

/// Size and last write time for each hit, read on every search thread.
fn attributes(hits: &[Hit], cancelled: &(impl Fn() -> bool + Sync)) -> Option<Vec<Option<Attributes>>> {
    let next = AtomicUsize::new(0);
    let parts: Vec<Vec<(usize, Option<Attributes>)>> = std::thread::scope(|scope| {
        let work = || {
            let mut read = Vec::new();
            while !cancelled() {
                let at = next.fetch_add(1, Relaxed);
                let Some(hit) = hits.get(at) else { break };
                read.push((at, attributes_of(&hit.path())));
            }
            read
        };
        let handles: Vec<_> = (0..threads()).map(|_| scope.spawn(work)).collect();
        handles.into_iter().map(|h| h.join().expect("sort thread panicked")).collect()
    });
    if cancelled() {
        return None;
    }
    let mut all = vec![None; hits.len()];
    for (at, read) in parts.into_iter().flatten() {
        all[at] = read;
    }
    Some(all)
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

    /// What the index's sort does, without an index.
    fn sort(hits: &mut Vec<Hit>, sort: Sort, cancelled: &(impl Fn() -> bool + Sync)) -> bool {
        let Some(keys) = keys(hits, sort.by, cancelled) else { return false };
        let mut keyed: Vec<_> = keys.into_iter().zip(hits.drain(..)).collect();
        keyed.sort_by(|(a, _), (b, _)| compare(a, b, sort.descending));
        hits.extend(keyed.into_iter().map(|(_, hit)| hit));
        true
    }

    #[test]
    fn names_go_folders_first_and_numbers_by_value() {
        let mut hits = vec![hit("b10.txt", false), hit("B2.txt", false), hit("zed", true), hit("a.txt", false)];
        assert!(sort(&mut hits, Sort::first(Order::Name), &|| false));
        assert_eq!(names(&hits), ["zed", "a.txt", "B2.txt", "b10.txt"]);
        assert!(sort(&mut hits, Sort::first(Order::Name).then(Order::Name), &|| false));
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
        let mut hits =
            vec![at("folder", true), at("small", false), at("gone", false), at("big", false), at("middle", false)];
        assert!(sort(&mut hits, Sort::first(Order::Size), &|| false));
        assert_eq!(names(&hits), ["big", "middle", "small", "folder", "gone"]);
        assert!(sort(&mut hits, Sort::first(Order::Size).then(Order::Size), &|| false));
        assert_eq!(names(&hits), ["small", "middle", "big", "folder", "gone"]);
        std::fs::remove_dir_all(&dir).unwrap();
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
