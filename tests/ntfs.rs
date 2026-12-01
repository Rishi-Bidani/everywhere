//! The MFT reader against real NTFS volumes made by mkntfs and libntfs-3g.
//!
//! Each fixture has a manifest of what Windows would list: hard links under every name, junctions
//! as files, cloud folders followed, deleted files gone, NTFS's own files hidden.

use std::collections::BTreeSet;
use std::path::Path;

use everywhere::ntfs::{Snapshot, Stats};

const IMAGES: [&str; 5] = ["default", "cluster512", "record4096", "cluster64k", "fragmented"];

fn fixture(file: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ntfs").join(file);
    zstd::stream::decode_all(std::fs::File::open(&path).unwrap()).unwrap()
}

fn read(image: &Vec<u8>) -> std::io::Result<(BTreeSet<String>, Stats)> {
    let snapshot = Snapshot::read(image)?;
    let stats = snapshot.stats();
    let mut paths = vec![Some(String::new())];
    let mut listed = BTreeSet::new();
    snapshot.for_each_folder(|folder, entries| {
        let parent = paths.get(folder as usize).cloned().flatten().expect("a folder arrived before its parent");
        assert!(entries.is_sorted_by(|a, b| a.name <= b.name), "unsorted listing");
        for entry in entries {
            let path = if parent.is_empty() { entry.name.to_owned() } else { format!("{parent}\\{}", entry.name) };
            let kind = match entry.folder {
                Some(number) => {
                    assert!(number > folder, "a folder is numbered before its parent");
                    if paths.len() <= number as usize {
                        paths.resize(number as usize + 1, None);
                    }
                    paths[number as usize] = Some(path.clone());
                    'D'
                }
                None => 'F',
            };
            listed.insert(format!("{kind} {path}"));
        }
    })?;
    Ok((listed, stats))
}

#[test]
fn lists_exactly_what_is_on_each_volume() {
    for name in IMAGES {
        let (listed, stats) = read(&fixture(&format!("{name}.img.zst"))).unwrap();
        let manifest = String::from_utf8(fixture(&format!("{name}.txt.zst"))).unwrap();
        let expected: BTreeSet<String> = manifest.lines().map(str::to_owned).collect();

        let missing: Vec<_> = expected.difference(&listed).take(8).collect();
        let extra: Vec<_> = listed.difference(&expected).take(8).collect();
        println!("{name}: {} entries, {stats:?}", listed.len());
        assert!(missing.is_empty() && extra.is_empty(), "{name}: missing {missing:?}, extra {extra:?}");
        assert_eq!(stats.damaged, 0, "{name}");
    }
}

#[test]
fn the_fixtures_cover_the_hard_cases() {
    let (_, stats) = read(&fixture("fragmented.img.zst")).unwrap();
    assert!(stats.fragments > 100, "$MFT should need an attribute list, has {} fragments", stats.fragments);
    let (_, stats) = read(&fixture("record4096.img.zst")).unwrap();
    assert_eq!(stats.mft_bytes / stats.records, 4096);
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

/// Corrupt disks may give errors or odd listings, but never a panic, a hang or a folder loop.
#[test]
fn survives_corrupt_volumes() {
    for name in ["default", "cluster512", "fragmented"] {
        let original = fixture(&format!("{name}.img.zst"));
        let records: Vec<usize> =
            (0..original.len() - 1024).step_by(512).filter(|&at| &original[at..at + 4] == b"FILE").collect();
        let mut image = original.clone();
        let mut random = Random(0x9e37_79b9_7f4a_7c15);

        for round in 0..1500 {
            let mut touched = Vec::new();
            for _ in 0..=random.below(24) {
                let base = match random.below(10) {
                    0 => 0,              // boot sector
                    1..=3 => records[0], // $MFT's own record
                    _ => records[random.below(records.len())],
                };
                // The first 512 bytes hold the headers, run lists and parent references.
                let span = if random.below(4) == 0 { 1024 } else { 512 };
                let at = base + random.below(span);
                image[at] = match random.below(4) {
                    0 => 0,
                    1 => 0xff,
                    2 => image[at] ^ (1 << random.below(8)),
                    _ => random.below(256) as u8,
                };
                touched.push(at);
            }
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read(&image).map(|_| ())));
            assert!(result.is_ok(), "{name} round {round}: panicked after changing {touched:?}");
            for at in touched {
                image[at] = original[at];
            }
        }
    }
}

#[test]
fn rejects_what_is_not_ntfs() {
    assert!(read(&vec![]).is_err());
    assert!(read(&vec![0; 65536]).is_err());
    let image = fixture("default.img.zst");
    assert!(read(&image[..4096].to_vec()).is_err());
}
