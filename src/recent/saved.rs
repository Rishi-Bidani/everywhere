//! `recent.bin`, beside the index.

use std::io;
use std::path::Path;

use super::Recent;
use crate::journal::Position;

const MAGIC: &[u8; 8] = b"EVRYRC01";
/// The longest path Windows allows, in UTF-8.
const MAX_PATH_BYTES: usize = 32_768 * 3;

fn put_text(out: &mut Vec<u8>, text: &str) {
    out.extend((text.len() as u32).to_le_bytes());
    out.extend(text.as_bytes());
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(taken)
    }

    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }

    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }

    fn u64(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    fn text(&mut self) -> Option<&'a str> {
        let len = self.u32()? as usize;
        if len > MAX_PATH_BYTES {
            return None;
        }
        std::str::from_utf8(self.take(len)?).ok()
    }
}

impl Recent {
    pub fn save(&self, file: &Path) -> io::Result<()> {
        let mut out = MAGIC.to_vec();
        out.push(self.swept as u8);
        out.extend((self.positions.len() as u32).to_le_bytes());
        for (drive, position) in &self.positions {
            put_text(&mut out, drive);
            out.extend(position.journal.to_le_bytes());
            out.extend(position.next.to_le_bytes());
        }
        out.extend((self.changes.len() as u32).to_le_bytes());
        for change in self.changes.values() {
            put_text(&mut out, &change.path);
            out.extend(change.time.to_le_bytes());
            out.push(change.is_dir as u8);
        }
        if let Some(folder) = file.parent() {
            std::fs::create_dir_all(folder)?;
        }
        let incoming = file.with_extension("tmp");
        std::fs::write(&incoming, out)?;
        std::fs::rename(&incoming, file)
    }

    /// `None` if there is no usable file, and then it all starts over.
    pub fn load(file: &Path) -> Option<Self> {
        let bytes = std::fs::read(file).ok()?;
        let mut from = Reader(&bytes);
        if from.take(MAGIC.len())? != MAGIC {
            return None;
        }
        let mut recent = Self { swept: from.u8()? != 0, ..Self::default() };
        for _ in 0..from.u32()? {
            let drive = from.text()?.to_owned();
            recent.positions.push((drive, Position { journal: from.u64()?, next: from.u64()? }));
        }
        for _ in 0..from.u32()? {
            let (path, time, is_dir) = (from.text()?, from.u64()?, from.u8()? != 0);
            // Anything else, like a network path, would be contacted just by showing the list.
            if !matches!(path.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic()) {
                return None;
            }
            recent.add(path, time, is_dir);
        }
        recent.stamp = 0;
        Some(recent)
    }
}
