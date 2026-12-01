//! One MFT record and the attributes in it.

use super::bytes::{Reference, u16_at, u32_at, u64_at};

pub const ATTRIBUTE_LIST: u32 = 0x20;
pub const FILE_NAME: u32 = 0x30;
pub const DATA: u32 = 0x80;
pub const REPARSE_POINT: u32 = 0xc0;
const END: u32 = 0xffff_ffff;

const IN_USE: u16 = 1;
const DIRECTORY: u16 = 2;
/// Update sequence numbers guard every 512 bytes, whatever the sector size.
const STRIDE: usize = 512;

const DOS_ONLY: u8 = 2;
const ATTRIBUTE_REPARSE: u32 = 0x400;

pub enum Parsed<'a> {
    Free,
    /// Torn by a write in progress, or corrupt.
    Damaged,
    Used(Record<'a>),
}

#[derive(Clone, Copy)]
pub struct Record<'a> {
    bytes: &'a [u8],
    first_attribute: usize,
    pub sequence: u16,
    pub is_dir: bool,
    /// Set on records that only hold overflow attributes of another.
    pub base: Option<Reference>,
}

impl<'a> Record<'a> {
    /// Undoes the update sequence in place, then parses.
    pub fn parse(bytes: &'a mut [u8]) -> Parsed<'a> {
        match bytes.get(..4) {
            Some(b"FILE") => {}
            Some(b"BAAD") => return Parsed::Damaged,
            _ => return Parsed::Free,
        }
        let Some(flags) = u16_at(bytes, 0x16) else { return Parsed::Damaged };
        if flags & IN_USE == 0 {
            return Parsed::Free;
        }
        if fix_up(bytes).is_none() {
            return Parsed::Damaged;
        }
        Self::header(bytes, flags).map_or(Parsed::Damaged, Parsed::Used)
    }

    fn header(bytes: &'a [u8], flags: u16) -> Option<Self> {
        let used = u32_at(bytes, 0x18)? as usize;
        let first_attribute = u16_at(bytes, 0x14)? as usize;
        if first_attribute >= used {
            return None;
        }
        let base = Reference::at(bytes, 0x20)?;
        Some(Self {
            bytes: bytes.get(..used)?,
            first_attribute,
            sequence: u16_at(bytes, 0x10)?,
            is_dir: flags & DIRECTORY != 0,
            base: (base.record != 0 || base.sequence != 0).then_some(base),
        })
    }

    pub fn attributes(&self) -> impl Iterator<Item = Attribute<'a>> + use<'a> {
        let bytes = self.bytes;
        let mut at = self.first_attribute;
        std::iter::from_fn(move || {
            let kind = u32_at(bytes, at)?;
            let len = u32_at(bytes, at + 4)? as usize;
            if kind == END || len < 0x18 {
                return None;
            }
            let attribute = Attribute { kind, bytes: bytes.get(at..at + len)? };
            at += len;
            Some(attribute)
        })
    }

    /// The tag of a resident reparse point.
    pub fn reparse_tag(&self) -> Option<u32> {
        let point = self.attributes().find(|a| a.kind == REPARSE_POINT)?;
        u32_at(point.value()?, 0)
    }
}

fn fix_up(record: &mut [u8]) -> Option<()> {
    let offset = u16_at(record, 4)? as usize;
    let count = u16_at(record, 6)? as usize;
    if count != record.len() / STRIDE + 1 || offset + count * 2 > STRIDE - 2 {
        return None;
    }
    let expected = u16_at(record, offset)?;
    for sector in 1..count {
        let end = sector * STRIDE - 2;
        if u16_at(record, end)? != expected {
            return None;
        }
        record.copy_within(offset + sector * 2..offset + sector * 2 + 2, end);
    }
    Some(())
}

#[derive(Clone, Copy)]
pub struct Attribute<'a> {
    pub kind: u32,
    bytes: &'a [u8],
}

pub struct NonResident<'a> {
    pub first_vcn: u64,
    /// Both sizes are only meaningful in the piece with `first_vcn` zero.
    pub size: u64,
    pub initialized: u64,
    pub runs: &'a [u8],
}

impl<'a> Attribute<'a> {
    pub fn is_unnamed(&self) -> bool {
        self.bytes[9] == 0
    }

    pub fn value(&self) -> Option<&'a [u8]> {
        if self.bytes[8] != 0 {
            return None;
        }
        let len = u32_at(self.bytes, 0x10)? as usize;
        let at = u16_at(self.bytes, 0x14)? as usize;
        self.bytes.get(at..at.checked_add(len)?)
    }

    pub fn non_resident(&self) -> Option<NonResident<'a>> {
        if self.bytes[8] == 0 {
            return None;
        }
        Some(NonResident {
            first_vcn: u64_at(self.bytes, 0x10)?,
            size: u64_at(self.bytes, 0x30)?,
            initialized: u64_at(self.bytes, 0x38)?,
            runs: self.bytes.get(u16_at(self.bytes, 0x20)? as usize..)?,
        })
    }
}

/// One link to a file. A file has one for each hard link.
pub struct FileName<'a> {
    pub parent: Reference,
    utf16: &'a [u8],
    /// The tag the directory entry advertises, for when the reparse point isn't in this record.
    pub reparse_tag: Option<u32>,
}

impl<'a> FileName<'a> {
    /// `None` for 8.3 aliases as well as malformed names.
    pub fn parse(value: &'a [u8]) -> Option<Self> {
        let len = *value.get(0x40)? as usize;
        if len == 0 || *value.get(0x41)? == DOS_ONLY {
            return None;
        }
        let reparse = u32_at(value, 0x38)? & ATTRIBUTE_REPARSE != 0;
        Some(Self {
            parent: Reference::at(value, 0)?,
            utf16: value.get(0x42..0x42 + len * 2)?,
            reparse_tag: if reparse { u32_at(value, 0x3c) } else { None },
        })
    }

    /// Appends the name, or returns false if it can't be a real one.
    pub fn push_to(&self, out: &mut String) -> bool {
        let start = out.len();
        let units = self.utf16.as_chunks::<2>().0.iter().map(|&unit| u16::from_le_bytes(unit));
        for c in char::decode_utf16(units) {
            let c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
            // A separator or NUL from a corrupt volume would corrupt paths further on.
            if matches!(c, '\0' | '\\' | '/') {
                out.truncate(start);
                return false;
            }
            out.push(c);
        }
        if matches!(&out[start..], "." | "..") {
            out.truncate(start);
            return false;
        }
        true
    }
}
