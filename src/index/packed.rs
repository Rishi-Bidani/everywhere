//! Compressed byte blocks, the varints inside them, and a small cache of decoded ones.

use std::cell::RefCell;

use zstd::bulk::Decompressor;

use super::stored::Stored;

/// Higher levels are slower to search and, on file names, barely smaller or even larger.
const LEVEL: i32 = 3;

thread_local! {
    static DECODER: RefCell<Decompressor<'static>> =
        RefCell::new(Decompressor::new().expect("out of memory creating a decoder"));
}

#[derive(Default)]
pub struct Packed {
    pub raw_len: u32,
    pub data: Stored<u8>,
    /// See `filter`. Empty means the block always has to be read.
    pub filter: Stored<u64>,
}

impl Packed {
    pub fn new(raw: &[u8]) -> Self {
        if raw.is_empty() {
            return Self::default();
        }
        let data = zstd::bulk::compress(raw, LEVEL).expect("compressing to memory cannot fail");
        Self { raw_len: raw.len() as u32, data: Stored::new(&data), filter: Stored::default() }
    }

    pub fn unpack<'a>(&self, buf: &'a mut Vec<u8>) -> &'a mut [u8] {
        let len = self.raw_len as usize;
        if len == 0 {
            return &mut [];
        }
        if buf.len() < len {
            buf.resize(len, 0);
        }
        DECODER
            .with_borrow_mut(|decoder| decoder.decompress_to_buffer(&self.data, &mut buf[..len]))
            .expect("index blocks are checksummed on load");
        &mut buf[..len]
    }

    pub fn heap_bytes(&self) -> usize {
        self.data.heap_bytes() + self.filter.heap_bytes()
    }
}

pub fn put(out: &mut Vec<u8>, mut value: u32) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

#[inline]
pub fn take(bytes: &[u8], at: &mut usize) -> u32 {
    let mut value = 0;
    let mut shift = 0;
    loop {
        let byte = bytes[*at];
        *at += 1;
        value |= ((byte & 0x7f) as u32) << shift;
        if byte < 0x80 {
            return value;
        }
        shift += 7;
    }
}

/// Maps a wrapping difference to a small number, whichever direction it went.
#[inline]
pub fn zigzag(difference: u32) -> u32 {
    (difference << 1) ^ ((difference as i32 >> 31) as u32)
}

#[inline]
pub fn unzigzag(value: u32) -> u32 {
    (value >> 1) ^ (value & 1).wrapping_neg()
}

/// The most recently used decoded blocks.
pub struct Recent<T> {
    slots: Vec<(u32, T)>,
    capacity: usize,
}

impl<T> Recent<T> {
    pub fn new(capacity: usize) -> Self {
        Self { slots: Vec::new(), capacity }
    }

    pub fn get(&mut self, key: u32) -> Option<&mut T> {
        let at = self.slots.iter().position(|(k, _)| *k == key)?;
        self.slots[..=at].rotate_right(1);
        Some(&mut self.slots[0].1)
    }

    /// Returns what had to make room.
    pub fn put(&mut self, key: u32, value: T) -> Option<(u32, T)> {
        let evicted = if self.slots.len() >= self.capacity { self.slots.pop() } else { None };
        self.slots.insert(0, (key, value));
        evicted
    }

    pub fn forget(&mut self, key: u32) {
        self.slots.retain(|(k, _)| *k != key);
    }

    pub fn clear(&mut self) {
        self.slots = Vec::new();
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut (u32, T)> {
        self.slots.iter_mut()
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }
}
