//! The folder table, compressed in pages of 1,024 with a write-back cache.
//!
//! Stored column by column as differences, a folder costs about 4 bytes instead of 16.

use std::sync::Mutex;

use super::packed::{Packed, Recent, put, take, unzigzag, zigzag};
use super::{DirId, FREE, NONE, NameId};

const PAGE: usize = 1024;
const RECENT_PAGES: usize = 20;

#[derive(Debug, Clone, Copy)]
pub struct Dir {
    pub parent: DirId,
    pub name: NameId,
    pub block: u32,
    /// Hash of the children, zero until the folder has been scanned.
    pub hash: u32,
}

const VACANT: Dir = Dir { parent: FREE, name: 0, block: NONE, hash: 0 };

struct Page {
    dirs: Box<[Dir]>,
    dirty: bool,
}

struct State {
    packed: Vec<Packed>,
    recent: Recent<Page>,
}

fn encode(page: u32, dirs: &[Dir]) -> Packed {
    let base = page * PAGE as u32;
    let mut raw = Vec::with_capacity(dirs.len() * 10);
    for (id, dir) in (base..).zip(dirs) {
        put(&mut raw, zigzag(id.wrapping_sub(dir.parent)));
    }
    let mut previous = 0;
    for dir in dirs {
        put(&mut raw, zigzag(dir.name.wrapping_sub(previous)));
        previous = dir.name;
    }
    previous = 0;
    for dir in dirs {
        put(&mut raw, zigzag(dir.block.wrapping_sub(previous)));
        previous = dir.block;
    }
    for dir in dirs {
        raw.extend_from_slice(&dir.hash.to_le_bytes());
    }
    Packed::new(&raw)
}

fn decode(page: u32, packed: &Packed, buf: &mut Vec<u8>, dirs: &mut [Dir]) {
    let base = page * PAGE as u32;
    let raw = &*packed.unpack(buf);
    let mut at = 0;
    for (id, dir) in (base..).zip(dirs.iter_mut()) {
        dir.parent = id.wrapping_sub(unzigzag(take(raw, &mut at)));
    }
    let mut previous = 0u32;
    for dir in dirs.iter_mut() {
        previous = previous.wrapping_add(unzigzag(take(raw, &mut at)));
        dir.name = previous;
    }
    previous = 0;
    for dir in dirs.iter_mut() {
        previous = previous.wrapping_add(unzigzag(take(raw, &mut at)));
        dir.block = previous;
    }
    for (dir, hash) in dirs.iter_mut().zip(raw[at..].as_chunks::<4>().0) {
        dir.hash = u32::from_le_bytes(*hash);
    }
}

impl State {
    fn page(&mut self, page: u32) -> &mut Page {
        if self.recent.get(page).is_none() {
            let mut dirs = vec![VACANT; PAGE].into_boxed_slice();
            let packed = &self.packed[page as usize];
            if packed.raw_len > 0 {
                decode(page, packed, &mut Vec::new(), &mut dirs);
            }
            if let Some((old, evicted)) = self.recent.put(page, Page { dirs, dirty: false })
                && evicted.dirty
            {
                self.packed[old as usize] = encode(old, &evicted.dirs);
            }
        }
        self.recent.get(page).expect("just inserted")
    }

    fn flush(&mut self) {
        for (page, cached) in self.recent.iter_mut() {
            if cached.dirty {
                self.packed[*page as usize] = encode(*page, &cached.dirs);
                cached.dirty = false;
            }
        }
    }
}

pub struct Table {
    state: Mutex<State>,
    len: u32,
}

impl Default for Table {
    fn default() -> Self {
        Self::from_parts(Vec::new(), 0)
    }
}

impl Table {
    pub fn from_parts(packed: Vec<Packed>, len: u32) -> Self {
        Self { state: Mutex::new(State { packed, recent: Recent::new(RECENT_PAGES) }), len }
    }

    pub fn len(&self) -> u32 {
        self.len
    }

    /// Ids outside the table read as free.
    pub fn get(&self, id: DirId) -> Dir {
        if id >= self.len {
            return VACANT;
        }
        self.state.lock().unwrap().page(id / PAGE as u32).dirs[id as usize % PAGE]
    }

    pub fn update(&mut self, id: DirId, change: impl FnOnce(&mut Dir)) {
        let page = self.state.get_mut().unwrap().page(id / PAGE as u32);
        change(&mut page.dirs[id as usize % PAGE]);
        page.dirty = true;
    }

    pub fn push(&mut self, dir: Dir) -> DirId {
        let id = self.len;
        self.len += 1;
        if (id as usize).is_multiple_of(PAGE) {
            self.state.get_mut().unwrap().packed.push(Packed::default());
        }
        self.update(id, |slot| *slot = dir);
        id
    }

    /// Visits every folder in id order.
    pub fn for_each(&self, mut visit: impl FnMut(DirId, &Dir)) {
        let mut state = self.state.lock().unwrap();
        state.flush();
        let mut dirs = vec![VACANT; PAGE];
        let mut buf = Vec::new();
        for (page, packed) in (0u32..).zip(&state.packed) {
            decode(page, packed, &mut buf, &mut dirs);
            let base = page * PAGE as u32;
            for (id, dir) in (base..self.len).zip(&dirs) {
                visit(id, dir);
            }
        }
    }

    pub fn update_all(&mut self, mut change: impl FnMut(&mut Dir)) {
        let len = self.len;
        let state = self.state.get_mut().unwrap();
        state.flush();
        state.recent.clear();
        let mut dirs = vec![VACANT; PAGE];
        let mut buf = Vec::new();
        for (page, packed) in (0u32..).zip(state.packed.iter_mut()) {
            decode(page, packed, &mut buf, &mut dirs);
            let used = (len - page * PAGE as u32).min(PAGE as u32) as usize;
            dirs[..used].iter_mut().for_each(&mut change);
            *packed = encode(page, &dirs);
        }
    }

    /// Writes the cache back and frees it.
    pub fn forget_recent(&self) {
        let mut state = self.state.lock().unwrap();
        state.flush();
        state.recent.clear();
    }

    /// Runs `read` over the up-to-date pages.
    pub fn with_pages<R>(&self, read: impl FnOnce(&[Packed]) -> R) -> R {
        let mut state = self.state.lock().unwrap();
        state.flush();
        read(&state.packed)
    }

    pub fn heap_bytes(&self) -> usize {
        let state = self.state.lock().unwrap();
        state.packed.iter().map(Packed::heap_bytes).sum::<usize>()
            + state.packed.capacity() * size_of::<Packed>()
            + state.recent.len() * PAGE * size_of::<Dir>()
    }
}
