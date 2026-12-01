//! Turns the MFT into folder listings, parents first, without holding the tree in memory.
//!
//! The MFT is in record order and says only "this name is in that folder". One sequential pass keeps
//! a 12-byte row for each folder and packs the links away compressed. Then folders are numbered
//! depth first, and the links are unpacked a few hundred thousand at a time, grouped by that number.

use std::io;

use super::record::{FILE_NAME, FileName, Parsed, Record};
use super::stream::Mft;
use super::{Disk, corrupt};

const ROOT: u32 = 5;
/// Records below this are NTFS's own, and Windows never lists them.
const FIRST_USER_RECORD: u32 = 16;
const READ_SIZE: usize = 1024 * 1024;
const PACK_AT: usize = 512 * 1024;
const LINK_HEADER: usize = 12;
/// Links unpacked at once. More is faster and takes more memory.
const PER_BATCH: usize = 250_000;
const NAME_SURROGATE: u32 = 0x2000_0000;
const NONE: u32 = u32::MAX;

#[derive(Debug, Clone, Copy)]
struct Dir {
    record: u32,
    parent: u32,
    sequence: u16,
    parent_sequence: u16,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub records: u64,
    pub mft_bytes: u64,
    pub fragments: usize,
    pub folders: usize,
    pub links: usize,
    pub damaged: usize,
    pub packed_bytes: usize,
}

/// A child in a listing.
#[derive(Debug, Clone, Copy)]
pub struct Entry<'a> {
    pub name: &'a str,
    /// For a folder, the number its own listing will arrive under.
    pub folder: Option<u32>,
}

pub struct Snapshot {
    /// Sorted by record.
    dirs: Vec<Dir>,
    packed: Vec<(Box<[u8]>, usize)>,
    stats: Stats,
}

impl Snapshot {
    pub fn read(disk: &impl Disk) -> io::Result<Self> {
        let mft = Mft::open(disk)?;
        let size = mft.record_size();
        let records = mft.records();
        if records > NONE as u64 {
            return Err(corrupt("too many records"));
        }
        let mut stats =
            Stats { records, mft_bytes: records * size as u64, fragments: mft.fragments(), ..Stats::default() };
        let mut out = Self { dirs: Vec::new(), packed: Vec::new(), stats };
        let mut links = Vec::with_capacity(PACK_AT + 1024);
        let mut name = String::new();
        let mut buf = vec![0; READ_SIZE];
        let mut retry = vec![0; size];

        let mut number = 0u64;
        while number < records {
            let count = ((READ_SIZE / size) as u64).min(records - number) as usize;
            let chunk = &mut buf[..count * size];
            mft.read(number * size as u64, chunk)?;
            for bytes in chunk.chunks_exact_mut(size) {
                let record = match Record::parse(bytes) {
                    Parsed::Damaged => {
                        // On a live volume, usually a write that has finished by now.
                        mft.read(number * size as u64, &mut retry)?;
                        Record::parse(&mut retry)
                    }
                    parsed => parsed,
                };
                match record {
                    Parsed::Free => {}
                    Parsed::Damaged => stats.damaged += 1,
                    Parsed::Used(record) => {
                        out.add(number as u32, &record, &mut links, &mut name, &mut stats);
                        if links.len() >= PACK_AT {
                            out.pack(&mut links)?;
                        }
                    }
                }
                number += 1;
            }
        }
        out.pack(&mut links)?;
        out.dirs.shrink_to_fit();
        if out.find(ROOT).is_none() {
            return Err(corrupt("the volume has no root folder"));
        }
        stats.folders = out.dirs.len();
        stats.packed_bytes = out.packed.iter().map(|(data, _)| data.len()).sum();
        out.stats = stats;
        Ok(out)
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// Each link is `parent, parent sequence, owner, name length`, then the name.
    fn add(&mut self, number: u32, record: &Record, links: &mut Vec<u8>, name: &mut String, stats: &mut Stats) {
        let owner = match record.base {
            Some(base) => match u32::try_from(base.record) {
                Ok(owner) => owner,
                Err(_) => return,
            },
            None => number,
        };
        if owner < FIRST_USER_RECORD {
            if number == ROOT {
                self.dirs.push(Dir { record: ROOT, parent: NONE, sequence: record.sequence, parent_sequence: 0 });
            }
            return;
        }

        let mut first_parent = None;
        let mut advertised_tag = None;
        for value in record.attributes().filter(|a| a.kind == FILE_NAME).filter_map(|a| a.value()) {
            let Some(file_name) = FileName::parse(value) else { continue };
            let Ok(parent) = u32::try_from(file_name.parent.record) else { continue };
            name.clear();
            if !file_name.push_to(name) {
                continue;
            }
            first_parent.get_or_insert((parent, file_name.parent.sequence));
            advertised_tag = advertised_tag.or(file_name.reparse_tag);
            links.extend_from_slice(&parent.to_le_bytes());
            links.extend_from_slice(&file_name.parent.sequence.to_le_bytes());
            links.extend_from_slice(&owner.to_le_bytes());
            links.extend_from_slice(&(name.len() as u16).to_le_bytes());
            links.extend_from_slice(name.as_bytes());
            stats.links += 1;
        }

        if record.is_dir && record.base.is_none() {
            let is_link = record.reparse_tag().or(advertised_tag).is_some_and(|tag| tag & NAME_SURROGATE != 0);
            if !is_link {
                // A name that overflowed into another record is linked up in `number_folders`.
                let (parent, parent_sequence) = first_parent.unwrap_or((NONE, 0));
                self.dirs.push(Dir { record: number, parent, sequence: record.sequence, parent_sequence });
            }
        }
    }

    fn pack(&mut self, links: &mut Vec<u8>) -> io::Result<()> {
        if !links.is_empty() {
            let packed = zstd::bulk::compress(links, 1)?;
            self.packed.push((Box::from(packed.as_slice()), links.len()));
            links.clear();
        }
        Ok(())
    }

    fn find(&self, record: u32) -> Option<usize> {
        self.dirs.binary_search_by_key(&record, |dir| dir.record).ok()
    }

    fn find_parent(&self, record: u32, sequence: u16) -> Option<usize> {
        // A sequence mismatch is a leftover pointing at a reused record.
        self.find(record).filter(|&at| sequence == 0 || self.dirs[at].sequence == sequence)
    }

    fn for_each_link(&self, mut visit: impl FnMut(u32, u16, u32, &[u8])) -> io::Result<()> {
        let mut raw = Vec::new();
        for (packed, len) in &self.packed {
            raw.resize(*len, 0);
            zstd::bulk::decompress_to_buffer(packed, &mut raw[..])?;
            let mut at = 0;
            while at + LINK_HEADER <= raw.len() {
                let word = |from: usize| [raw[from], raw[from + 1], raw[from + 2], raw[from + 3]];
                let parent = u32::from_le_bytes(word(at));
                let sequence = u16::from_le_bytes([raw[at + 4], raw[at + 5]]);
                let owner = u32::from_le_bytes(word(at + 6));
                let len = u16::from_le_bytes([raw[at + 10], raw[at + 11]]) as usize;
                let start = at + LINK_HEADER;
                visit(parent, sequence, owner, &raw[start..start + len]);
                at = start + len;
            }
        }
        Ok(())
    }

    /// Finds the number of each folder, depth first from the root, and how many are reachable.
    fn number_folders(&mut self) -> io::Result<(Vec<u32>, usize)> {
        if self.dirs.iter().any(|dir| dir.parent == NONE && dir.record != ROOT) {
            let mut fixes = Vec::new();
            self.for_each_link(|parent, sequence, owner, _| {
                if let Some(at) = self.find(owner)
                    && self.dirs[at].parent == NONE
                    && self.dirs[at].record != ROOT
                {
                    fixes.push((at, parent, sequence));
                }
            })?;
            for (at, parent, sequence) in fixes {
                self.dirs[at].parent = parent;
                self.dirs[at].parent_sequence = sequence;
            }
        }

        let count = self.dirs.len();
        let mut first_child = vec![NONE; count];
        let mut next_sibling = vec![NONE; count];
        for at in (0..count).rev() {
            let dir = self.dirs[at];
            if dir.record == ROOT {
                continue;
            }
            if let Some(parent) = self.find_parent(dir.parent, dir.parent_sequence) {
                next_sibling[at] = first_child[parent];
                first_child[parent] = at as u32;
            }
        }

        // Only what the root reaches gets a number, so loops and orphans fall away.
        let mut numbers = vec![NONE; count];
        let mut pending = vec![self.find(ROOT).ok_or_else(|| corrupt("the volume has no root folder"))? as u32];
        let mut next = 0;
        while let Some(top) = pending.pop() {
            let at = top as usize;
            if numbers[at] != NONE {
                continue;
            }
            numbers[at] = next;
            next += 1;
            if next_sibling[at] != NONE {
                pending.push(next_sibling[at]);
            }
            if first_child[at] != NONE {
                pending.push(first_child[at]);
            }
        }
        Ok((numbers, next as usize))
    }

    /// Calls `visit` for every folder in number order, so parents come first and the root is zero.
    /// Children are sorted by name, then files before folders, like `Children`.
    pub fn for_each_folder(mut self, mut visit: impl FnMut(u32, &[Entry])) -> io::Result<()> {
        let (numbers, folders) = self.number_folders()?;

        let mut sizes = vec![0u32; folders];
        self.for_each_link(|parent, sequence, _, _| {
            if let Some(at) = self.find_parent(parent, sequence)
                && numbers[at] != NONE
            {
                sizes[numbers[at] as usize] += 1;
            }
        })?;

        let mut first = 0;
        while first < folders {
            let (mut end, mut batch) = (first, 0);
            while end < folders && (end == first || batch + sizes[end] as usize <= PER_BATCH) {
                batch += sizes[end] as usize;
                end += 1;
            }

            // (folder, name start, name length, the child's own number)
            let mut rows: Vec<(u32, u32, u16, u32)> = Vec::with_capacity(batch);
            let mut text = Vec::new();
            self.for_each_link(|parent, sequence, owner, name| {
                let Some(at) = self.find_parent(parent, sequence) else { return };
                let folder = numbers[at];
                if folder == NONE || !(first..end).contains(&(folder as usize)) {
                    return;
                }
                let child = self.find(owner).map_or(NONE, |child| numbers[child]);
                // A folder's number is always above its parent's. Anything else is a loop on disk.
                let child = if child != NONE && child > folder { child } else { NONE };
                rows.push((folder, text.len() as u32, name.len() as u16, child));
                text.extend_from_slice(name);
            })?;
            let name = |start: u32, len: u16| &text[start as usize..start as usize + len as usize];
            rows.sort_unstable_by(|a, b| {
                a.0.cmp(&b.0).then_with(|| name(a.1, a.2).cmp(name(b.1, b.2)).then((a.3 != NONE).cmp(&(b.3 != NONE))))
            });

            let mut groups = rows.chunk_by(|a, b| a.0 == b.0).peekable();
            let mut entries = Vec::new();
            for folder in first as u32..end as u32 {
                entries.clear();
                if let Some(group) = groups.next_if(|group| group[0].0 == folder) {
                    entries.extend(group.iter().map(|&(_, start, len, child)| Entry {
                        name: std::str::from_utf8(name(start, len)).unwrap_or_default(),
                        folder: (child != NONE).then_some(child),
                    }));
                }
                visit(folder, &entries);
            }
            first = end;
        }
        Ok(())
    }
}
