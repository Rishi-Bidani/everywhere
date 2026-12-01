//! Bounds-checked little-endian reads. Everything in this module's parent is untrusted disk data.

pub fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at.checked_add(2)?)?.try_into().ok()?))
}

pub fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))
}

pub fn u64_at(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(bytes.get(at..at.checked_add(8)?)?.try_into().ok()?))
}

/// A file reference: a 48-bit record number and the 16-bit sequence that tells reuses apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reference {
    pub record: u64,
    pub sequence: u16,
}

impl Reference {
    pub fn at(bytes: &[u8], at: usize) -> Option<Self> {
        let raw = u64_at(bytes, at)?;
        Some(Self { record: raw & 0xffff_ffff_ffff, sequence: (raw >> 48) as u16 })
    }
}
