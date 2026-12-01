//! A listing holds the sorted children of one folder as references into the name store.
//!
//! Each child is the difference from the id after the previous name, with the low bit marking a
//! folder. Folders add the difference from the previous folder id. Most children take 1-3 bytes.

use super::packed::{put, take, unzigzag, zigzag};
use super::{DirId, NameId};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub name: NameId,
    pub dir: Option<DirId>,
}

pub fn encode(parent: DirId, entries: &[Entry]) -> Vec<u8> {
    let mut out = Vec::with_capacity(entries.len() * 3);
    let (mut next_name, mut last_dir) = (0u32, parent);
    for entry in entries {
        put(&mut out, (zigzag(entry.name.wrapping_sub(next_name)) << 1) | entry.dir.is_some() as u32);
        next_name = entry.name + 1;
        if let Some(dir) = entry.dir {
            put(&mut out, zigzag(dir.wrapping_sub(last_dir)));
            last_dir = dir;
        }
    }
    out
}

pub fn entries(parent: DirId, bytes: &[u8]) -> impl Iterator<Item = Entry> + '_ {
    let (mut at, mut next_name, mut last_dir) = (0, 0u32, parent);
    std::iter::from_fn(move || {
        if at >= bytes.len() {
            return None;
        }
        let code = take(bytes, &mut at);
        let name = next_name.wrapping_add(unzigzag(code >> 1));
        next_name = name.wrapping_add(1);
        let dir = (code & 1 == 1).then(|| {
            last_dir = last_dir.wrapping_add(unzigzag(take(bytes, &mut at)));
            last_dir
        });
        Some(Entry { name, dir })
    })
}
