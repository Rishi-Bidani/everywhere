//! Parallel search.
//!
//! The first pass matches every distinct name, the second finds the entries that use those names.
//! Only the best few are turned back into text.

use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicU8, AtomicU16, AtomicUsize, Ordering::Relaxed};

use crate::index::filter::{self, IdSet};
use crate::index::names::split;
use crate::index::{DirId, FREE, Index, NONE, NameId, blocks, listing};
use crate::path_pattern::PathPatterns;
use crate::query::{NO_MATCH, Query};

/// More threads than this cost buffers without gaining much.
const MAX_THREADS: usize = 6;

#[derive(Debug, Clone)]
pub struct Hit {
    pub name: String,
    pub folder: String,
    pub is_dir: bool,
}

impl Hit {
    pub fn path(&self) -> String {
        let slash = if self.folder.ends_with('\\') { "" } else { "\\" };
        format!("{}{slash}{}", self.folder, self.name)
    }
}

#[derive(Debug, Default)]
pub struct Found {
    pub hits: Vec<Hit>,
    pub total: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Candidate {
    score: u32,
    name: NameId,
    parent: DirId,
    is_dir: bool,
}

pub(crate) fn threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get()).min(MAX_THREADS)
}

/// Runs `work` on every search thread and collects what each returns.
fn parallel<T: Send>(work: impl Fn() -> T + Sync) -> Vec<T> {
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads()).map(|_| scope.spawn(&work)).collect();
        handles.into_iter().map(|h| h.join().expect("search thread panicked")).collect()
    })
}

fn per_name(count: usize) -> Vec<AtomicU16> {
    (0..count).map(|_| AtomicU16::new(0)).collect()
}

/// Returns `None` if `cancelled` turned true before the search finished.
pub fn search(index: &Index, query: &Query, limit: usize, cancelled: &(impl Fn() -> bool + Sync)) -> Option<Found> {
    Some(rank(index, query, limit, cancelled)?.resolve(index, limit))
}

/// The best matches in order, not yet turned into text.
#[derive(Default)]
pub struct Ranked {
    best: Vec<Candidate>,
    total: usize,
}

impl Ranked {
    pub fn len(&self) -> usize {
        self.best.len()
    }

    pub fn is_empty(&self) -> bool {
        self.best.is_empty()
    }

    /// How many matched, including those past the limit.
    pub fn total(&self) -> usize {
        self.total
    }

    /// Spells out the first `count`. Fewer is faster, as fewer names have to be decompressed.
    pub fn resolve(&self, index: &Index, count: usize) -> Found {
        Found { hits: to_hits(index, &self.best[..count.min(self.best.len())]), total: self.total }
    }

    /// Spells out all of them, `size` at a time.
    pub fn spell<'a>(&'a self, index: &'a Index, size: usize) -> impl Iterator<Item = Vec<Hit>> + 'a {
        self.best.chunks(size).map(move |chunk| to_hits(index, chunk))
    }
}

/// Returns `None` if `cancelled` turned true before the search finished.
pub fn rank(index: &Index, query: &Query, limit: usize, cancelled: &(impl Fn() -> bool + Sync)) -> Option<Ranked> {
    if query.is_empty() || limit == 0 {
        return Some(Ranked::default());
    }
    let names = match_names(index, query, cancelled);
    if cancelled() {
        return None;
    }
    let Some(names) = names else { return Some(Ranked::default()) };
    let folders = query.paths().map(|paths| folder_states(index, paths, &names));
    let inside = query.scope().map(|top| subtree(index, top));
    let (mut best, total) = match_entries(index, query, &names, folders.as_ref(), inside.as_deref(), limit, cancelled);
    if cancelled() {
        return None;
    }
    if best.len() > limit {
        best.select_nth_unstable(limit);
        best.truncate(limit);
        best.shrink_to_fit();
    }
    best.sort_unstable();
    Some(Ranked { best, total })
}

/// A few bits for each of many items, in as few bytes as will hold them.
struct BitColumn {
    bytes: Vec<AtomicU8>,
    per_item: usize,
}

impl BitColumn {
    fn new(items: usize, bits: usize) -> Self {
        let per_item = bits.div_ceil(8);
        Self { bytes: (0..items * per_item).map(|_| AtomicU8::new(0)).collect(), per_item }
    }

    #[inline]
    fn set(&self, item: usize, bits: u64) {
        for byte in 0..self.per_item {
            self.bytes[item * self.per_item + byte].store((bits >> (8 * byte)) as u8, Relaxed);
        }
    }

    #[inline]
    fn get(&self, item: usize) -> u64 {
        (0..self.per_item)
            .fold(0, |bits, byte| bits | (self.bytes[item * self.per_item + byte].load(Relaxed) as u64) << (8 * byte))
    }
}

struct NameMatches {
    scores: Vec<AtomicU16>,
    /// The path parts each name matches, when the query has any.
    parts: BitColumn,
    ids: IdSet,
}

/// Returns `None` if no name matches.
fn match_names(index: &Index, query: &Query, cancelled: &(impl Fn() -> bool + Sync)) -> Option<NameMatches> {
    let names = &index.names;
    let count = names.count as usize;
    let mut matches = NameMatches {
        scores: per_name(count),
        parts: BitColumn::new(count, query.paths().map_or(0, PathPatterns::part_bits)),
        ids: IdSet::default(),
    };
    // Any name can be a folder on the way, so path queries have to see them all.
    let anchor = query.anchor().filter(|_| query.paths().is_none());
    let needed = anchor.map(|anchor| filter::needed(anchor.needle())).unwrap_or_default();
    let next = AtomicUsize::new(0);

    let found = parallel(|| {
        let mut buf = Vec::new();
        let mut any = false;
        let mut ids = IdSet::default();
        let mut check = |id: NameId, name: &[u8]| {
            if matches.parts.per_item > 0 {
                matches.parts.set(id as usize, query.match_parts(name));
            }
            let score = query.match_name(name);
            if score != NO_MATCH {
                any = true;
                ids.insert(id);
                matches.scores[id as usize].store(score, Relaxed);
            }
        };
        while !cancelled() {
            let block = next.fetch_add(1, Relaxed);
            if block >= names.block_count() {
                break;
            }
            if !names.may_match(block, &needed) {
                continue;
            }
            let (start, text) = names.block(block, &mut buf);
            text.make_ascii_lowercase();
            let Some(anchor) = anchor else {
                for (id, name) in (start..).zip(split(text)) {
                    check(id, name);
                }
                continue;
            };
            // Jump between occurrences, counting the names skipped over.
            let (mut at, mut id) = (0, start);
            while let Some(offset) = anchor.find(&text[at..]) {
                let hit = at + offset;
                let (mut begin, mut skipped) = (at, 0);
                for end in memchr::memchr_iter(0, &text[at..hit]) {
                    begin = at + end + 1;
                    skipped += 1;
                }
                id += skipped;
                let end = memchr::memchr(0, &text[hit..]).map_or(text.len(), |i| hit + i);
                check(id, &text[begin..end]);
                id += 1;
                at = end + 1;
                if at >= text.len() {
                    break;
                }
            }
        }
        any.then_some(ids)
    });
    let mut any = false;
    for ids in found.into_iter().flatten() {
        any = true;
        matches.ids.merge(&ids);
    }
    any.then_some(matches)
}

/// Each folder's pattern states, worked out from its parent's.
fn folder_states(index: &Index, paths: &PathPatterns, names: &NameMatches) -> BitColumn {
    let count = index.folder_slots();
    let states = BitColumn::new(count, paths.state_bits());
    let mut done = vec![false; count];
    let mut settle = |id: DirId, parent: DirId, name: NameId| {
        let before = match parent {
            NONE => paths.start(),
            _ if !done[parent as usize] => return false,
            _ => states.get(parent as usize),
        };
        states.set(id as usize, paths.descend(before, names.parts.get(name as usize)));
        done[id as usize] = true;
        true
    };

    // Folders nearly always follow their parent. Only reused ids have to wait for another round.
    let mut waiting = Vec::new();
    index.for_each_folder(|id, parent, name| {
        if parent != FREE && !settle(id, parent, name) {
            waiting.push((id, parent, name));
        }
    });
    loop {
        let before = waiting.len();
        waiting.retain(|&(id, parent, name)| !settle(id, parent, name));
        if waiting.len() == before {
            return states;
        }
    }
}

/// Which folders are `top` or somewhere inside it.
fn subtree(index: &Index, top: DirId) -> Vec<bool> {
    let count = index.folder_slots();
    let mut inside = vec![false; count];
    let mut done = vec![false; count];
    let mut settle = |id: DirId, parent: DirId| {
        let within = match parent {
            _ if id == top => true,
            NONE => false,
            _ if !done[parent as usize] => return false,
            _ => inside[parent as usize],
        };
        inside[id as usize] = within;
        done[id as usize] = true;
        true
    };
    // As for path states, only reused ids come before their parent.
    let mut waiting = Vec::new();
    index.for_each_folder(|id, parent, _| {
        if parent != FREE && !settle(id, parent) {
            waiting.push((id, parent));
        }
    });
    loop {
        let before = waiting.len();
        waiting.retain(|&(id, parent)| !settle(id, parent));
        if waiting.len() == before {
            return inside;
        }
    }
}

fn match_entries(
    index: &Index,
    query: &Query,
    names: &NameMatches,
    folders: Option<&BitColumn>,
    inside: Option<&[bool]>,
    limit: usize,
    cancelled: &(impl Fn() -> bool + Sync),
) -> (Vec<Candidate>, usize) {
    let next = AtomicUsize::new(0);
    let parts = parallel(|| {
        let mut best = BinaryHeap::new();
        let mut total = 0;
        let mut buf = Vec::new();
        while !cancelled() {
            let block = next.fetch_add(1, Relaxed);
            if block >= index.blocks.block_count() {
                break;
            }
            if !index.blocks.may_match(block, &names.ids) {
                continue;
            }
            let raw = index.blocks.block(block, &mut buf);
            for (parent, range) in blocks::records(raw) {
                if inside.is_some_and(|inside| !inside[parent as usize]) {
                    continue;
                }
                let states = folders.map_or(0, |folders| folders.get(parent as usize));
                for entry in listing::entries(parent, &raw[range]) {
                    let name_score = names.scores[entry.name as usize].load(Relaxed);
                    if name_score == NO_MATCH {
                        continue;
                    }
                    let is_dir = entry.dir.is_some();
                    let Some(score) = query.match_entry(name_score, is_dir) else { continue };
                    if let Some(paths) = query.paths()
                        && !paths.matches(states, names.parts.get(entry.name as usize))
                    {
                        continue;
                    }

                    total += 1;
                    let candidate = Candidate { score, name: entry.name, parent, is_dir };
                    if best.len() < limit {
                        best.push(candidate);
                    } else if best.peek().is_some_and(|worst| candidate < *worst) {
                        best.pop();
                        best.push(candidate);
                    }
                }
            }
        }
        (best.into_vec(), total)
    });
    let total = parts.iter().map(|(_, total)| total).sum();
    // Sized up front, as growing it could take twice the room when the limit is large.
    let mut all = Vec::with_capacity(parts.iter().map(|(best, _)| best.len()).sum());
    for (best, _) in parts {
        all.extend(best);
    }
    (all, total)
}

fn to_hits(index: &Index, best: &[Candidate]) -> Vec<Hit> {
    // Collect every id first, so each block of names is decompressed once.
    let mut wanted: Vec<NameId> = Vec::new();
    let mut chains: Vec<Vec<NameId>> = Vec::with_capacity(best.len());
    for candidate in best {
        let mut chain = Vec::new();
        let mut at = candidate.parent;
        while at != NONE {
            let (parent, name) = index.parent_and_name(at);
            chain.push(name);
            at = parent;
        }
        wanted.push(candidate.name);
        wanted.extend_from_slice(&chain);
        chains.push(chain);
    }
    let text = index.names.lookup(wanted, false);

    // The order is left alone, so the first few are the same however many are resolved.
    best.iter()
        .zip(chains)
        .map(|(candidate, chain)| {
            let parts: Vec<_> = chain.iter().rev().map(|&id| String::from_utf8_lossy(text.get(id))).collect();
            let mut folder = parts.join("\\");
            if folder.ends_with(':') {
                folder.push('\\');
            }
            let name = String::from_utf8_lossy(text.get(candidate.name)).into_owned();
            Hit { name, folder, is_dir: candidate.is_dir }
        })
        .collect()
}
