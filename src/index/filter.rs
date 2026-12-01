//! Small per-block filters, so searches only decompress blocks that could match.
//!
//! Both can pass a block that has no match, but never skip one that has.

/// 2 KB for each 128 KB of names: which three-byte sequences occur, ignoring ASCII case.
const TRIGRAM_BITS: u32 = 14;
/// 4 KB for each block of listings: which runs of 32 name ids are used.
const ID_BITS: u32 = 15;
const ID_RUN: u32 = 5;

fn trigram(bytes: &[u8; 3]) -> usize {
    let [a, b, c] = bytes.map(|byte| byte.to_ascii_lowercase() as u32);
    ((a | b << 8 | c << 16).wrapping_mul(0x9e37_79b1) >> (32 - TRIGRAM_BITS)) as usize
}

fn set(bits: &mut [u64], at: usize) {
    bits[at / 64] |= 1 << (at % 64);
}

pub fn trigrams(text: &[u8]) -> Box<[u64]> {
    let mut bits = vec![0; 1 << (TRIGRAM_BITS - 6)];
    for window in text.array_windows::<3>() {
        // Nothing can match across two names.
        if !window.contains(&0) {
            set(&mut bits, trigram(window));
        }
    }
    bits.into()
}

/// The trigrams a match must contain. Empty if the needle is too short to filter on.
pub fn needed(needle: &[u8]) -> Vec<usize> {
    needle.array_windows::<3>().map(trigram).collect()
}

pub fn may_contain(filter: &[u64], needed: &[usize]) -> bool {
    filter.is_empty() || needed.iter().all(|&at| filter[at / 64] >> (at % 64) & 1 == 1)
}

/// A set of name ids, at the granularity the filters use.
#[derive(Clone)]
pub struct IdSet(pub Box<[u64]>);

impl Default for IdSet {
    fn default() -> Self {
        Self(vec![0; 1 << (ID_BITS - 6)].into())
    }
}

impl IdSet {
    #[inline]
    pub fn insert(&mut self, id: u32) {
        set(&mut self.0, (id >> ID_RUN) as usize % (1 << ID_BITS));
    }

    pub fn merge(&mut self, other: &IdSet) {
        self.0.iter_mut().zip(&other.0).for_each(|(into, from)| *into |= from);
    }

    pub fn may_intersect(&self, filter: &[u64]) -> bool {
        filter.is_empty() || self.0.iter().zip(filter).any(|(a, b)| a & b != 0)
    }
}
