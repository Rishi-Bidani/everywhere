//! The in-memory index, built to fit millions of files in about 25 MB:
//!
//! * `names`: each distinct name once, compressed.
//! * `blocks`: each folder's children as small references to those names, compressed.
//! * `table`: parent, name, location and hash of each folder, compressed in pages.

pub mod blocks;
mod children;
mod compact;
pub(crate) mod filter;
mod keyed;
pub mod listing;
pub mod names;
mod packed;
mod persist;
mod stored;
mod table;

use std::collections::HashMap;

use blocks::Blocks;
pub use children::Children;
use keyed::HashKey;
use listing::Entry;
use names::{Names, Seen};
use table::{Dir, Table};

use crate::journal::Position;

pub type DirId = u32;
pub type NameId = u32;
pub const NONE: u32 = u32::MAX;
pub(crate) const FREE: u32 = u32::MAX - 1;

/// Slots for remembering names, as powers of two. The big one is only held during a first scan.
const SEEN_BITS: u32 = 13;
const SEEN_BITS_BULK: u32 = 17;
/// During a first scan, duplicates are merged each time this many names pile up. It pauses the scan
/// for a second or so, and keeps the peak from depending on the order folders happened to be read in.
const BULK_MERGE_EVERY: u32 = 160_000;

#[derive(Debug, Clone, Copy)]
pub struct Subfolder {
    pub id: DirId,
    /// Position among the children it was listed with.
    pub child: usize,
    pub is_new: bool,
}

pub struct Index {
    key: HashKey,
    table: Table,
    free_dirs: Vec<DirId>,
    /// Deleted ids, not reused until no scan can still hold them.
    retired: Vec<DirId>,
    root_ids: Vec<DirId>,
    pub(crate) names: Names,
    seen: Seen,
    bulk: bool,
    /// Number of names after duplicates were last merged.
    merged_count: u32,
    pub(crate) blocks: Blocks,
    entries: usize,
    revision: u64,
    /// How far into each drive's journal the index is up to date.
    positions: Vec<(String, Position)>,
    moves: u64,
}

impl Default for Index {
    fn default() -> Self {
        Self {
            key: HashKey::random(),
            table: Table::default(),
            free_dirs: Vec::new(),
            retired: Vec::new(),
            root_ids: Vec::new(),
            names: Names::default(),
            seen: Seen::new(SEEN_BITS),
            bulk: false,
            merged_count: 0,
            blocks: Blocks::default(),
            entries: 0,
            revision: 0,
            positions: Vec::new(),
            moves: 0,
        }
    }
}

impl Index {
    /// Number of indexed files and folders, not counting roots.
    pub fn len(&self) -> usize {
        self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries == 0
    }

    /// Increases on every modification.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Increases when anything that gets saved changes, journal positions included.
    pub fn save_stamp(&self) -> u64 {
        self.revision + self.moves
    }

    pub fn position(&self, drive: &str) -> Option<Position> {
        self.positions.iter().find(|(name, _)| name == drive).map(|&(_, position)| position)
    }

    /// Promises that the index holds every change to `drive` before `position`.
    pub fn set_position(&mut self, drive: &str, position: Position) {
        match self.positions.iter_mut().find(|(name, _)| name == drive) {
            Some(slot) => slot.1 = position,
            None => self.positions.push((drive.to_owned(), position)),
        }
        self.moves += 1;
    }

    pub fn heap_bytes(&self) -> usize {
        self.table.heap_bytes()
            + self.names.heap_bytes()
            + self.blocks.heap_bytes()
            + (self.free_dirs.capacity() + self.retired.capacity()) * size_of::<DirId>()
    }

    /// What `set_children` should be given, and what `hash` is compared with. Differs between indexes.
    pub fn hash_children(&self, children: &Children) -> u32 {
        children.hash(&self.key)
    }

    pub fn roots(&self) -> Vec<(DirId, String)> {
        self.root_ids.iter().map(|&id| (id, self.names.get(self.table.get(id).name))).collect()
    }

    /// Roots are named without a trailing slash: `C:`.
    pub fn add_root(&mut self, path: &str) -> DirId {
        let path = path.trim_end_matches('\\');
        if let Some((id, _)) = self.roots().into_iter().find(|(_, name)| name == path) {
            return id;
        }
        let name = self.seen.intern(path.as_bytes(), &self.key, &mut self.names);
        let id = self.alloc(NONE, name);
        self.root_ids.push(id);
        self.revision += 1;
        id
    }

    pub fn remove_root(&mut self, root: DirId) {
        let name = self.names.get(self.table.get(root).name);
        self.positions.retain(|(drive, _)| *drive != name);
        self.root_ids.retain(|&id| id != root);
        self.remove_tree(root);
        self.recycle();
        self.revision += 1;
    }

    /// Remembers far more names, for a scan that starts from nothing.
    pub fn begin_bulk(&mut self) {
        self.bulk = true;
        self.seen = Seen::new(SEEN_BITS_BULK);
    }

    fn reset_seen(&mut self) {
        self.seen = Seen::new(SEEN_BITS);
    }

    pub fn is_live(&self, id: DirId) -> bool {
        self.table.get(id).parent != FREE
    }

    pub fn hash(&self, id: DirId) -> u32 {
        self.table.get(id).hash
    }

    pub(crate) fn parent_and_name(&self, id: DirId) -> (DirId, NameId) {
        let dir = self.table.get(id);
        (dir.parent, dir.name)
    }

    /// One more than the highest folder id.
    pub(crate) fn folder_slots(&self) -> usize {
        self.table.len() as usize
    }

    /// Visits id, parent and name of every folder slot, in id order.
    pub(crate) fn for_each_folder(&self, mut visit: impl FnMut(DirId, DirId, NameId)) {
        self.table.for_each(|id, dir| visit(id, dir.parent, dir.name));
    }

    fn listing(&self, id: DirId) -> Vec<Entry> {
        let bytes = self.blocks.read(self.table.get(id).block, id);
        listing::entries(id, &bytes).collect()
    }

    /// Ids of the subfolders, in the order they were listed. Needs no names, so it is cheap.
    pub fn subfolders(&self, id: DirId) -> Vec<DirId> {
        let bytes = self.blocks.read(self.table.get(id).block, id);
        listing::entries(id, &bytes).filter_map(|entry| entry.dir).collect()
    }

    /// How many entries each subfolder holds, by name. Read from the index alone, never the disk.
    pub fn subfolder_counts(&self, id: DirId) -> Vec<(String, usize)> {
        let folders: Vec<Entry> = self.listing(id).into_iter().filter(|e| e.dir.is_some()).collect();
        let names = self.names.lookup(folders.iter().map(|e| e.name).collect(), false);
        folders
            .iter()
            .filter_map(|entry| {
                let sub = entry.dir?;
                let bytes = self.blocks.read(self.table.get(sub).block, sub);
                let name = String::from_utf8_lossy(names.get(entry.name)).into_owned();
                Some((name, listing::entries(sub, &bytes).count()))
            })
            .collect()
    }

    pub fn resolve(&self, path: &str) -> Option<DirId> {
        let path = path.trim_end_matches('\\');
        let (root, rest) = self.roots().into_iter().find_map(|(id, name)| {
            let head = path.get(..name.len())?;
            let rest = &path[name.len()..];
            (head.eq_ignore_ascii_case(&name) && (rest.is_empty() || rest.starts_with('\\'))).then_some((id, rest))
        })?;

        let mut at = root;
        for part in rest.split('\\').filter(|p| !p.is_empty()) {
            let folders: Vec<Entry> = self.listing(at).into_iter().filter(|e| e.dir.is_some()).collect();
            // Listings are sorted, so an exact match only needs a few names decompressed.
            let found =
                folders.binary_search_by(|entry| self.names.get(entry.name).as_str().cmp(part)).ok().or_else(|| {
                    let names = self.names.lookup(folders.iter().map(|e| e.name).collect(), false);
                    folders.iter().position(|e| names.get(e.name).eq_ignore_ascii_case(part.as_bytes()))
                })?;
            at = folders[found].dir?;
        }
        Some(at)
    }

    /// Replaces the sorted children of a folder and returns all of its subfolders.
    pub fn set_children(&mut self, id: DirId, children: &Children, hash: u32) -> Vec<Subfolder> {
        let old = self.listing(id);
        let old_names = self.names.lookup(old.iter().map(|e| e.name).collect(), false);
        let mut old_files = HashMap::new();
        let mut old_dirs = HashMap::new();
        for &entry in &old {
            let name = old_names.get(entry.name);
            match entry.dir {
                Some(_) => old_dirs.insert(name, entry),
                None => old_files.insert(name, entry),
            };
        }

        let mut next = Vec::with_capacity(children.len());
        let mut subfolders = Vec::new();
        for (position, (child, is_dir)) in children.iter().enumerate() {
            let map = if is_dir { &mut old_dirs } else { &mut old_files };
            let previous = map.remove(child.as_bytes());
            let name = match previous {
                Some(entry) => entry.name,
                None => self.seen.intern(child.as_bytes(), &self.key, &mut self.names),
            };
            let dir = is_dir.then(|| {
                let kept = previous.and_then(|entry| entry.dir);
                let sub = kept.unwrap_or_else(|| self.alloc(id, name));
                subfolders.push(Subfolder { id: sub, child: position, is_new: kept.is_none() });
                sub
            });
            next.push(Entry { name, dir });
        }

        for gone in old_dirs.values().filter_map(|entry| entry.dir) {
            self.remove_tree(gone);
        }
        self.entries = self.entries + children.len() - old.len();
        self.store(id, &listing::encode(id, &next));
        self.table.update(id, |dir| dir.hash = hash);
        self.revision += 1;
        if self.bulk && self.names.count >= self.merged_count + BULK_MERGE_EVERY {
            self.reset_seen(); // Frees the big one while merging.
            self.forget_recent();
            crate::engine::release_memory();
            self.merge_names();
            crate::engine::release_memory();
            self.seen = Seen::new(SEEN_BITS_BULK);
        }
        subfolders
    }

    fn store(&mut self, id: DirId, bytes: &[u8]) {
        let table = &mut self.table;
        let location = table.get(id).block;
        self.blocks.write(location, id, bytes, |dir, at| table.update(dir, |d| d.block = at));
    }

    fn alloc(&mut self, parent: DirId, name: NameId) -> DirId {
        let dir = Dir { parent, name, block: NONE, hash: 0 };
        match self.free_dirs.pop() {
            Some(id) => {
                self.table.update(id, |slot| *slot = dir);
                id
            }
            None => self.table.push(dir),
        }
    }

    fn remove_tree(&mut self, top: DirId) {
        let mut pending = vec![top];
        while let Some(id) = pending.pop() {
            let bytes = self.blocks.read(self.table.get(id).block, id);
            for entry in listing::entries(id, &bytes) {
                self.entries -= 1;
                pending.extend(entry.dir);
            }
            self.store(id, &[]);
            self.table.update(id, |dir| dir.parent = FREE);
            self.retired.push(id);
        }
    }

    /// Call when no scan is running, as it makes deleted ids reusable.
    pub fn recycle(&mut self) {
        self.free_dirs.append(&mut self.retired);
    }

    /// True once enough unmerged names have built up to be worth compacting.
    pub fn needs_compact(&self) -> bool {
        self.names.count > self.merged_count + self.merged_count / 10 + 10_000
    }

    /// Merges duplicate names and gives back spare capacity.
    pub fn compact(&mut self) {
        self.recycle();
        self.bulk = false;
        self.reset_seen();
        self.forget_recent();
        self.merge_names();
        self.free_dirs.shrink_to_fit();
        self.blocks.sealed.shrink_to_fit();
        self.forget_recent();
        self.revision += 1;
    }

    /// Frees the caches of decoded blocks.
    pub fn forget_recent(&self) {
        self.table.forget_recent();
        self.names.forget_recent();
        self.blocks.forget_recent();
    }
}
