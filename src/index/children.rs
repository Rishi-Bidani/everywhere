//! The contents of one folder as read from disk.

use std::hash::Hasher;

use super::keyed::HashKey;

const CHUNK: usize = 60 * 1024;

#[derive(Debug, Clone, Copy)]
struct Item {
    chunk: u16,
    start: u16,
    len: u16,
    is_dir: bool,
    is_fresh: bool,
}

/// Names share buffers of 60 KB. One growing buffer would briefly need triple for a huge folder,
/// and `WinSxS` has one with 4.6 MB of names.
#[derive(Debug, Default)]
pub struct Children {
    chunks: Vec<String>,
    items: Vec<Item>,
}

impl Children {
    pub fn push(&mut self, name: &str, is_dir: bool) {
        if self.chunks.last().is_none_or(|chunk| chunk.len() + name.len() > CHUNK) {
            if let Some(full) = self.chunks.last_mut() {
                full.shrink_to_fit();
            }
            self.chunks.push(String::new());
        }
        let index = self.chunks.len() - 1;
        let text = &mut self.chunks[index];
        let (start, len) = (text.len() as u16, name.len() as u16);
        self.items.push(Item { chunk: index as u16, start, len, is_dir, is_fresh: false });
        text.push_str(name);
    }

    /// Says that what was pushed last has only just been created.
    pub(crate) fn mark_fresh(&mut self) {
        if let Some(last) = self.items.last_mut() {
            last.is_fresh = true;
        }
    }

    pub(crate) fn is_fresh(&self, at: usize) -> bool {
        self.items[at].is_fresh
    }

    /// Must be called after the last push, as listings are stored sorted.
    pub fn sort(&mut self) {
        let chunks = &self.chunks;
        let name =
            |item: &Item| &chunks[item.chunk as usize][item.start as usize..item.start as usize + item.len as usize];
        self.items.sort_unstable_by(|a, b| name(a).cmp(name(b)).then(a.is_dir.cmp(&b.is_dir)));
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn name(&self, at: usize) -> &str {
        let item = self.items[at];
        &self.chunks[item.chunk as usize][item.start as usize..item.start as usize + item.len as usize]
    }

    pub fn is_dir(&self, at: usize) -> bool {
        self.items[at].is_dir
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, bool)> {
        (0..self.len()).map(|at| (self.name(at), self.is_dir(at)))
    }

    /// Never returns zero, which means "not scanned".
    pub(super) fn hash(&self, key: &HashKey) -> u32 {
        let mut hasher = key.hasher();
        for (name, is_dir) in self.iter() {
            hasher.write(&[is_dir as u8 + 1]);
            hasher.write(name.as_bytes());
            hasher.write(&[0]);
        }
        let hash = hasher.finish();
        (hash ^ (hash >> 32)) as u32 | 1
    }
}

impl<'a> FromIterator<(&'a str, bool)> for Children {
    fn from_iter<I: IntoIterator<Item = (&'a str, bool)>>(iter: I) -> Self {
        let mut children = Self::default();
        for (name, is_dir) in iter {
            children.push(name, is_dir);
        }
        children.sort();
        children
    }
}
