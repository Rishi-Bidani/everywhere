//! Every distinct file or folder name, stored once.
//!
//! Names are numbered in the order they were first seen, which keeps related names in the same
//! block and references to them small. They are NUL-terminated and packed 128 KB at a time.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::keyed::HashKey;
use super::packed::{Packed, Recent};
use super::stored::Stored;
use super::{NameId, filter};

const SEAL_AT: usize = 128 * 1024;
const RECENT_BLOCKS: usize = 3;

pub struct Names {
    pub sealed: Vec<Packed>,
    /// The first id in each sealed block.
    pub starts: Vec<NameId>,
    pub tail: Vec<u8>,
    pub tail_start: NameId,
    pub count: u32,
    recent: Mutex<Recent<Vec<u8>>>,
}

impl Default for Names {
    fn default() -> Self {
        Self::from_parts(Vec::new(), Vec::new(), Vec::new(), 0, 0)
    }
}

/// Iterates NUL-terminated names.
pub fn split(text: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut at = 0;
    memchr::memchr_iter(0, text).map(move |end| {
        let name = &text[at..end];
        at = end + 1;
        name
    })
}

impl Names {
    pub fn from_parts(sealed: Vec<Packed>, starts: Vec<NameId>, tail: Vec<u8>, tail_start: NameId, count: u32) -> Self {
        Self { sealed, starts, tail, tail_start, count, recent: Mutex::new(Recent::new(RECENT_BLOCKS)) }
    }

    pub fn push(&mut self, name: &[u8]) -> NameId {
        let id = self.count;
        self.count += 1;
        self.tail.extend_from_slice(name);
        self.tail.push(0);
        if self.tail.len() >= SEAL_AT {
            self.sealed.push(Packed { filter: Stored::new(&filter::trigrams(&self.tail)), ..Packed::new(&self.tail) });
            self.starts.push(self.tail_start);
            self.tail.clear();
            self.tail_start = self.count;
        }
        id
    }

    /// Number of blocks, counting the tail.
    pub fn block_count(&self) -> usize {
        self.sealed.len() + 1
    }

    /// False only if no name in the block contains all of `needed`.
    pub fn may_match(&self, block: usize, needed: &[usize]) -> bool {
        self.sealed.get(block).is_none_or(|packed| filter::may_contain(&packed.filter, needed))
    }

    fn block_of(&self, id: NameId) -> usize {
        if id >= self.tail_start { self.sealed.len() } else { self.starts.partition_point(|&start| start <= id) - 1 }
    }

    fn block_start(&self, block: usize) -> NameId {
        self.starts.get(block).copied().unwrap_or(self.tail_start)
    }

    /// The first id of a block and its text, which the caller may modify.
    pub fn block<'a>(&self, block: usize, buf: &'a mut Vec<u8>) -> (NameId, &'a mut [u8]) {
        let text = if block < self.sealed.len() {
            self.sealed[block].unpack(buf)
        } else {
            buf.clear();
            buf.extend_from_slice(&self.tail);
            &mut buf[..]
        };
        (self.block_start(block), text)
    }

    pub fn get(&self, id: NameId) -> String {
        let block = self.block_of(id);
        let skip = (id - self.block_start(block)) as usize;
        let read = |text: &[u8]| String::from_utf8_lossy(split(text).nth(skip).unwrap_or_default()).into_owned();
        if block == self.sealed.len() {
            return read(&self.tail);
        }
        let mut recent = self.recent.lock().unwrap();
        if let Some(text) = recent.get(block as u32) {
            return read(text);
        }
        let mut buf = Vec::new();
        self.sealed[block].unpack(&mut buf);
        let name = read(&buf);
        recent.put(block as u32, buf);
        name
    }

    /// Reads many names at once. `lower` folds them to ASCII lowercase.
    pub fn lookup(&self, mut ids: Vec<NameId>, lower: bool) -> Lookup {
        ids.sort_unstable();
        ids.dedup();

        // One run of ids for each block that is needed.
        let mut runs = Vec::new();
        let mut from = 0;
        while from < ids.len() {
            let block = self.block_of(ids[from]);
            let end = if block < self.sealed.len() { self.block_start(block + 1) } else { self.count };
            let len = ids[from..].partition_point(|&id| id < end);
            runs.push((block, from..from + len));
            from += len;
        }

        let next = AtomicUsize::new(0);
        let threads = crate::search::threads().min(runs.len().div_ceil(8));
        let work = || {
            let mut found = Vec::new();
            let mut buf = Vec::new();
            while let Some((block, range)) = runs.get(next.fetch_add(1, Ordering::Relaxed)) {
                let (start, text) = self.block(*block, &mut buf);
                let wanted = &ids[range.clone()];
                let mut out = Vec::new();
                let mut done = 0;
                for (id, name) in (start..).zip(split(text)) {
                    if done == wanted.len() {
                        break;
                    }
                    if wanted[done] == id {
                        out.extend_from_slice(name);
                        out.push(0);
                        done += 1;
                    }
                }
                found.push((range.start, out));
            }
            found
        };
        let mut parts: Vec<(usize, Vec<u8>)> = if threads <= 1 {
            work()
        } else {
            std::thread::scope(|scope| {
                let handles: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
                handles.into_iter().flat_map(|h| h.join().expect("lookup thread panicked")).collect()
            })
        };
        parts.sort_unstable_by_key(|(at, _)| *at);

        let mut text = Vec::with_capacity(parts.iter().map(|(_, part)| part.len()).sum());
        for (_, part) in parts {
            text.extend_from_slice(&part);
        }
        if lower {
            text.make_ascii_lowercase();
        }
        let ends = memchr::memchr_iter(0, &text).map(|end| end as u32).collect();
        Lookup { ids, ends, text }
    }

    pub fn forget_recent(&self) {
        self.recent.lock().unwrap().clear();
    }

    pub fn heap_bytes(&self) -> usize {
        self.sealed.iter().map(Packed::heap_bytes).sum::<usize>()
            + self.sealed.capacity() * size_of::<Packed>()
            + self.starts.capacity() * size_of::<NameId>()
            + self.tail.capacity()
            + self.recent.lock().unwrap().len() * SEAL_AT
    }
}

/// The result of reading many names.
pub struct Lookup {
    ids: Vec<NameId>,
    ends: Vec<u32>,
    text: Vec<u8>,
}

impl Lookup {
    pub fn get(&self, id: NameId) -> &[u8] {
        let Ok(at) = self.ids.binary_search(&id) else { return &[] };
        let start = if at == 0 { 0 } else { self.ends[at - 1] as usize + 1 };
        &self.text[start..self.ends[at] as usize]
    }
}

/// A bounded map from name to id. A miss only costs a duplicate, which compaction merges later.
pub struct Seen {
    hashes: Box<[u64]>,
    ids: Box<[NameId]>,
}

const WAYS: usize = 4;

impl Seen {
    pub fn new(bits: u32) -> Self {
        Self { hashes: vec![0; 1 << bits].into(), ids: vec![0; 1 << bits].into() }
    }

    pub fn intern(&mut self, name: &[u8], key: &HashKey, names: &mut Names) -> NameId {
        let hash = key.name(name);
        let set = (hash >> (64 - self.hashes.len().trailing_zeros())) as usize & !(WAYS - 1);
        let hashes = &mut self.hashes[set..set + WAYS];
        let ids = &mut self.ids[set..set + WAYS];
        let way = match hashes.iter().position(|&h| h == hash) {
            Some(way) => way,
            None => {
                hashes[WAYS - 1] = hash;
                ids[WAYS - 1] = names.push(name);
                WAYS - 1
            }
        };
        hashes[..=way].rotate_right(1);
        ids[..=way].rotate_right(1);
        ids[0]
    }
}
