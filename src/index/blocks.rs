//! Compressed storage for listings.
//!
//! Listings are appended to an uncompressed tail, which is sealed once it is large enough.
//! Each record is `folder id: u32, length: u32, listing`.

use std::ops::Range;
use std::sync::Mutex;

use super::filter::IdSet;
use super::packed::{Packed, Recent};
use super::stored::Stored;
use super::{DirId, NONE, listing};

const SEAL_AT: usize = 64 * 1024;
const SPLIT_AT: usize = 128 * 1024;
const TAIL: u32 = NONE - 1;
const RECENT_BLOCKS: usize = 4;

/// Yields each folder id with the range its listing occupies.
pub fn records(raw: &[u8]) -> impl Iterator<Item = (DirId, Range<usize>)> + '_ {
    let mut at = 0;
    std::iter::from_fn(move || {
        let header = raw.get(at..at + 8)?;
        let dir = u32::from_le_bytes(header[..4].try_into().unwrap());
        let len = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
        let start = at + 8;
        at = start + len;
        Some((dir, start..at))
    })
}

fn find(raw: &[u8], dir: DirId) -> Option<Range<usize>> {
    records(raw).find(|(id, _)| *id == dir).map(|(_, range)| range)
}

fn append(out: &mut Vec<u8>, dir: DirId, listing: &[u8]) {
    out.extend_from_slice(&dir.to_le_bytes());
    out.extend_from_slice(&(listing.len() as u32).to_le_bytes());
    out.extend_from_slice(listing);
}

fn pack(raw: &[u8]) -> Packed {
    if raw.is_empty() {
        return Packed::default();
    }
    let mut ids = IdSet::default();
    for (dir, range) in records(raw) {
        for entry in listing::entries(dir, &raw[range]) {
            ids.insert(entry.name);
        }
    }
    Packed { filter: Stored::new(&ids.0), ..Packed::new(raw) }
}

pub struct Blocks {
    pub sealed: Vec<Packed>,
    pub tail: Vec<u8>,
    free: Vec<u32>,
    recent: Mutex<Recent<Vec<u8>>>,
}

impl Default for Blocks {
    fn default() -> Self {
        Self::from_parts(Vec::new(), Vec::new())
    }
}

impl Blocks {
    pub fn from_parts(sealed: Vec<Packed>, tail: Vec<u8>) -> Self {
        let free = (0..sealed.len() as u32).filter(|&i| sealed[i as usize].raw_len == 0).collect();
        Self { sealed, tail, free, recent: Mutex::new(Recent::new(RECENT_BLOCKS)) }
    }

    /// Number of blocks, counting the tail.
    pub fn block_count(&self) -> usize {
        self.sealed.len() + 1
    }

    pub fn block<'a>(&'a self, block: usize, buf: &'a mut Vec<u8>) -> &'a [u8] {
        if block < self.sealed.len() { self.sealed[block].unpack(buf) } else { &self.tail }
    }

    /// False only if the block uses none of the wanted names.
    pub fn may_match(&self, block: usize, wanted: &IdSet) -> bool {
        self.sealed.get(block).is_none_or(|packed| wanted.may_intersect(&packed.filter))
    }

    pub fn read(&self, location: u32, dir: DirId) -> Vec<u8> {
        let copy = |raw: &[u8]| find(raw, dir).map_or_else(Vec::new, |range| raw[range].to_vec());
        match location {
            NONE => Vec::new(),
            TAIL => copy(&self.tail),
            block => {
                let mut recent = self.recent.lock().unwrap();
                if let Some(raw) = recent.get(block) {
                    return copy(raw);
                }
                let mut buf = Vec::new();
                self.sealed[block as usize].unpack(&mut buf);
                let listing = copy(&buf);
                recent.put(block, buf);
                listing
            }
        }
    }

    /// Replaces a listing. `relocated` is told about every folder whose location changed.
    pub fn write(&mut self, location: u32, dir: DirId, listing: &[u8], mut relocated: impl FnMut(DirId, u32)) {
        if location == TAIL {
            if let Some(range) = find(&self.tail, dir) {
                self.tail.drain(range.start - 8..range.end);
            }
        } else if location != NONE {
            self.recent.get_mut().unwrap().forget(location);
            let mut buf = Vec::new();
            let raw = &*self.sealed[location as usize].unpack(&mut buf);
            if let Some(range) = find(raw, dir) {
                let stays = !listing.is_empty() && raw.len() - range.len() + listing.len() <= SPLIT_AT;
                let mut next = Vec::with_capacity(raw.len() + listing.len());
                next.extend_from_slice(&raw[..range.start - 8]);
                if stays {
                    append(&mut next, dir, listing);
                }
                next.extend_from_slice(&raw[range.end..]);
                self.sealed[location as usize] = pack(&next);
                if next.is_empty() {
                    self.free.push(location);
                }
                if stays {
                    return;
                }
            }
        }

        if listing.is_empty() {
            relocated(dir, NONE);
            return;
        }
        append(&mut self.tail, dir, listing);
        relocated(dir, TAIL);
        if self.tail.len() >= SEAL_AT {
            self.seal(relocated);
        }
    }

    fn seal(&mut self, mut relocated: impl FnMut(DirId, u32)) {
        let block = pack(&self.tail);
        let at = match self.free.pop() {
            Some(at) => {
                self.recent.get_mut().unwrap().forget(at);
                self.sealed[at as usize] = block;
                at
            }
            None => {
                self.sealed.push(block);
                self.sealed.len() as u32 - 1
            }
        };
        for (dir, _) in records(&self.tail) {
            relocated(dir, at);
        }
        self.tail.clear();
        // One huge folder must not leave a multi-megabyte tail allocated.
        self.tail.shrink_to(SPLIT_AT);
    }

    pub fn for_each_record(&self, mut visit: impl FnMut(DirId, &[u8])) {
        let mut buf = Vec::new();
        for block in 0..self.block_count() {
            let raw = self.block(block, &mut buf);
            for (dir, range) in records(raw) {
                visit(dir, &raw[range]);
            }
        }
    }

    /// Replaces every listing without moving any folder to another block.
    pub fn rewrite_records(&mut self, mut rewrite: impl FnMut(DirId, &[u8]) -> Vec<u8>) {
        self.forget_recent();
        let mut convert = |raw: &[u8]| {
            let mut next = Vec::with_capacity(raw.len());
            for (dir, range) in records(raw) {
                append(&mut next, dir, &rewrite(dir, &raw[range]));
            }
            next
        };
        let mut buf = Vec::new();
        for block in &mut self.sealed {
            let next = convert(&*block.unpack(&mut buf));
            *block = pack(&next);
        }
        self.tail = convert(&self.tail);
    }

    pub fn forget_recent(&self) {
        self.recent.lock().unwrap().clear();
    }

    pub fn heap_bytes(&self) -> usize {
        self.sealed.iter().map(Packed::heap_bytes).sum::<usize>()
            + self.sealed.capacity() * size_of::<Packed>()
            + self.tail.capacity()
            + self.recent.lock().unwrap().len() * SEAL_AT
    }
}
