//! Merges duplicate names and drops unused ones.
//!
//! This is done in place, freeing old blocks as new ones are written, so it never needs two indexes'
//! worth of memory.

use super::listing::{self, Entry};
use super::names::{self, Names};
use super::{FREE, Index, NONE};

/// Names compared in each pass. Fewer means a smaller peak and a little more time.
const PER_PASS: usize = 50_000;

/// One bit per name.
struct Bits(Vec<u64>);

impl Bits {
    fn new(len: usize) -> Self {
        Self(vec![0; len.div_ceil(64)])
    }

    fn set(&mut self, at: usize, on: bool) {
        let bit = 1 << (at % 64);
        if on { self.0[at / 64] |= bit } else { self.0[at / 64] &= !bit }
    }

    fn get(&self, at: usize) -> bool {
        self.0[at / 64] >> (at % 64) & 1 == 1
    }
}

impl Index {
    pub(super) fn merge_names(&mut self) {
        self.names.forget_recent();
        let count = self.names.count as usize;

        let mut used = Bits::new(count);
        self.table.for_each(|_, dir| {
            if dir.parent != FREE {
                used.set(dir.name as usize, true);
            }
        });
        self.blocks.for_each_record(|parent, bytes| {
            for entry in listing::entries(parent, bytes) {
                used.set(entry.name as usize, true);
            }
        });

        // First each name points at the earliest identical one that is in use.
        let mut remap = vec![NONE; count];
        let mut buf = Vec::new();
        let passes = (count / PER_PASS + 1) as u64;
        let mut same = Vec::with_capacity(count / passes as usize + count / 64);
        for pass in 0..passes {
            same.clear();
            for block in 0..self.names.block_count() {
                let (start, text) = self.names.block(block, &mut buf);
                for (id, name) in (start..).zip(names::split(text)) {
                    if used.get(id as usize) {
                        let hash = self.key.name(name);
                        if (hash >> 8) % passes == pass {
                            same.push((hash, id));
                        }
                    }
                }
            }
            same.sort_unstable();
            for group in same.chunk_by(|a, b| a.0 == b.0) {
                for &(_, id) in group {
                    remap[id as usize] = group[0].1;
                }
            }
        }
        drop(same);

        // Then at its new id. Earlier entries are already final by the time they are followed.
        let mut next = 0;
        for id in 0..count {
            let target = remap[id];
            let kept = target == id as u32;
            used.set(id, kept);
            if kept {
                remap[id] = next;
                next += 1;
            } else if target != NONE {
                remap[id] = remap[target as usize];
            }
        }

        let old = std::mem::take(&mut self.names);
        let mut id = 0;
        let mut copy = |text: &[u8], kept: &mut Names| {
            for name in names::split(text) {
                if used.get(id) {
                    kept.push(name);
                }
                id += 1;
            }
        };
        for block in old.sealed {
            copy(&*block.unpack(&mut buf), &mut self.names);
        }
        copy(&old.tail, &mut self.names);

        self.blocks.rewrite_records(|parent, bytes| {
            let renumbered: Vec<Entry> = listing::entries(parent, bytes)
                .map(|entry| Entry { name: remap[entry.name as usize], ..entry })
                .collect();
            listing::encode(parent, &renumbered)
        });
        self.table.update_all(|dir| dir.name = if dir.parent == FREE { 0 } else { remap[dir.name as usize] });

        self.names.sealed.shrink_to_fit();
        self.names.starts.shrink_to_fit();
        self.merged_count = self.names.count;
        // Cached ids refer to the old numbering.
        self.reset_seen();
    }
}
