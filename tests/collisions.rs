//! Names chosen to collide must never be merged.

use everywhere::index::{Children, Index};
use everywhere::query::{Category, Query};
use everywhere::search::search;

/// Valid file names with equal 64-bit FNV-1a hashes, the hash the index used to trust.
const COLLIDING: [[&str; 2]; 3] = [
    ["8yn0iYCKYHlIj4-BwPqk", "GReLUrM4wMqfg9yzV3KQ"],
    ["gMPflVXtwGDXbIhP73TX", "LtHf1prlU1bCeYZEdqWf"],
    ["pFuM83THhM-Qw8FI5FKo", ".jPx7rOtTDteKAwvfOEo"],
];

fn fnv1a(text: &str) -> u64 {
    text.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
}

fn index_of(pair: [&str; 2]) -> Index {
    let mut index = Index::default();
    let root = index.add_root("C:");
    let children: Children = pair.into_iter().map(|name| (name, false)).collect();
    index.set_children(root, &children, 1);
    index
}

fn assert_both_found(index: &Index, pair: [&str; 2]) {
    for name in pair {
        let found = search(index, &Query::parse(name, Category::All), 10, &|| false).unwrap();
        let names: Vec<&str> = found.hits.iter().map(|hit| hit.name.as_str()).collect();
        assert_eq!(names, [name]);
    }
}

#[test]
fn the_names_really_collide() {
    for [a, b] in COLLIDING {
        assert_ne!(a, b);
        assert_eq!(fnv1a(a), fnv1a(b));
    }
}

#[test]
fn colliding_names_are_both_indexed() {
    for pair in COLLIDING {
        assert_both_found(&index_of(pair), pair);
    }
}

#[test]
fn colliding_names_survive_compaction() {
    for pair in COLLIDING {
        // One at a time, so the second can't be interned onto the first.
        let mut index = Index::default();
        for (root, name) in ["C:", "D:"].into_iter().zip(pair) {
            let id = index.add_root(root);
            let children: Children = [(name, false)].into_iter().collect();
            index.set_children(id, &children, 1);
        }
        index.compact();
        assert_both_found(&index, pair);
    }
}

#[test]
fn folder_hashes_are_keyed_per_index_and_survive_saving() {
    let children: Children = [("a.txt", false), ("b", true)].into_iter().collect();
    let hashes: Vec<u32> = (0..4).map(|_| Index::default().hash_children(&children)).collect();
    assert!(hashes.iter().any(|&hash| hash != hashes[0]), "the same key was used every time");

    let index = Index::default();
    let file = std::env::temp_dir().join(format!("everywhere-test-key-{}.bin", std::process::id()));
    index.save(&file).unwrap();
    let loaded = Index::load(&file);
    let _ = std::fs::remove_file(&file);
    assert_eq!(loaded.unwrap().hash_children(&children), index.hash_children(&children));
}
