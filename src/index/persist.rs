//! Saves the index as it is laid out in memory, so loading costs little more than reading the file.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::Path;

use super::blocks::Blocks;
use super::keyed::HashKey;
use super::names::Names;
use super::packed::Packed;
use super::stored::Stored;
use super::table::Table;
use super::{FREE, Index, NONE};
use crate::journal::Position;

/// Files from before 03 were built with an unkeyed hash, so may hold wrongly merged names. They are
/// rejected, and the index is rebuilt.
const MAGIC: &[u8; 8] = b"EVRYWH04";
/// The same without journal positions. Loads, and gets one full re-read.
const MAGIC_NO_POSITIONS: &[u8; 8] = b"EVRYWH03";

/// For the checksum only, which catches damage rather than tampering and so needs no key.
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;

fn fnv(hash: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(hash, |h, &b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
}

struct Writer<W> {
    inner: W,
    hash: u64,
}

impl<W: Write> Writer<W> {
    fn put(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.hash = fnv(self.hash, bytes);
        self.inner.write_all(bytes)
    }

    fn put_u32(&mut self, value: u32) -> io::Result<()> {
        self.put(&value.to_le_bytes())
    }

    fn put_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.put_u32(bytes.len() as u32)?;
        self.put(bytes)
    }

    fn put_packed(&mut self, blocks: &[Packed]) -> io::Result<()> {
        self.put_u32(blocks.len() as u32)?;
        for block in blocks {
            self.put_u32(block.raw_len)?;
            self.put_bytes(&block.data)?;
            self.put_u32(block.filter.len() as u32)?;
            for word in block.filter.iter() {
                self.put(&word.to_le_bytes())?;
            }
        }
        Ok(())
    }
}

struct Reader<R> {
    inner: R,
    hash: u64,
    /// Bytes left in the file, which bounds every length prefix.
    left: u64,
}

impl<R: Read> Reader<R> {
    fn fill(&mut self, buf: &mut [u8]) -> io::Result<()> {
        self.inner.read_exact(buf)?;
        self.left = self.left.saturating_sub(buf.len() as u64);
        self.hash = fnv(self.hash, buf);
        Ok(())
    }

    fn get_u32(&mut self) -> io::Result<u32> {
        let mut buf = [0; 4];
        self.fill(&mut buf)?;
        Ok(u32::from_le_bytes(buf))
    }

    fn get_count(&mut self, item_size: u64) -> io::Result<usize> {
        let count = self.get_u32()?;
        if count as u64 * item_size > self.left {
            return Err(invalid("length exceeds file size"));
        }
        Ok(count as usize)
    }

    fn get_bytes(&mut self) -> io::Result<Vec<u8>> {
        let mut buf = vec![0; self.get_count(1)?];
        self.fill(&mut buf)?;
        Ok(buf)
    }

    fn get_packed(&mut self) -> io::Result<Vec<Packed>> {
        let count = self.get_count(12)?;
        let mut blocks = Vec::with_capacity(count);
        // Reused, so loading leaves no trail of freed buffers.
        let (mut data, mut filter) = (Vec::new(), Vec::new());
        for _ in 0..count {
            let raw_len = self.get_u32()?;
            data.resize(self.get_count(1)?, 0);
            self.fill(&mut data)?;
            filter.resize(self.get_count(8)?, 0);
            for word in filter.iter_mut() {
                let mut bytes = [0; 8];
                self.fill(&mut bytes)?;
                *word = u64::from_le_bytes(bytes);
            }
            blocks.push(Packed { raw_len, data: Stored::new(&data), filter: Stored::new(&filter) });
        }
        Ok(blocks)
    }
}

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

impl Index {
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let temp = path.with_extension("tmp");
        let mut out = Writer { inner: BufWriter::new(File::create(&temp)?), hash: FNV_OFFSET };

        out.put(MAGIC)?;
        out.put(self.key.bytes())?;
        out.put_u32(self.positions.len() as u32)?;
        for (drive, position) in &self.positions {
            out.put_bytes(drive.as_bytes())?;
            out.put(&position.journal.to_le_bytes())?;
            out.put(&position.next.to_le_bytes())?;
        }
        out.put_u32(self.entries as u32)?;
        out.put_u32(self.merged_count)?;

        out.put_u32(self.table.len())?;
        self.table.with_pages(|pages| out.put_packed(pages))?;

        out.put_u32(self.names.count)?;
        out.put_u32(self.names.tail_start)?;
        out.put_packed(&self.names.sealed)?;
        for &start in &self.names.starts {
            out.put_u32(start)?;
        }
        out.put_bytes(&self.names.tail)?;

        out.put_packed(&self.blocks.sealed)?;
        out.put_bytes(&self.blocks.tail)?;

        let hash = out.hash;
        out.inner.write_all(&hash.to_le_bytes())?;
        out.inner.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        std::fs::rename(temp, path)
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let left = file.metadata()?.len();
        let mut input = Reader { inner: BufReader::new(file), hash: FNV_OFFSET, left };

        let mut magic = [0; 8];
        input.fill(&mut magic)?;
        if &magic != MAGIC && &magic != MAGIC_NO_POSITIONS {
            return Err(invalid("not an Everywhere index"));
        }
        let mut key = [0; HashKey::LEN];
        input.fill(&mut key)?;
        let mut positions = Vec::new();
        if &magic == MAGIC {
            for _ in 0..input.get_count(20)? {
                let drive = String::from_utf8(input.get_bytes()?).map_err(|_| invalid("bad drive name"))?;
                let (mut journal, mut next) = ([0; 8], [0; 8]);
                input.fill(&mut journal)?;
                input.fill(&mut next)?;
                let position = Position { journal: u64::from_le_bytes(journal), next: u64::from_le_bytes(next) };
                positions.push((drive, position));
            }
        }
        let entries = input.get_u32()? as usize;
        let merged_count = input.get_u32()?;

        let table_len = input.get_u32()?;
        let pages = input.get_packed()?;

        let name_count = input.get_u32()?;
        let tail_start = input.get_u32()?;
        let name_blocks = input.get_packed()?;
        let mut starts = Vec::with_capacity(name_blocks.len());
        for _ in 0..name_blocks.len() {
            starts.push(input.get_u32()?);
        }
        let name_tail = input.get_bytes()?;

        let sealed = input.get_packed()?;
        let tail = input.get_bytes()?;

        let expected = input.hash;
        let mut stored = [0; 8];
        input.inner.read_exact(&mut stored)?;
        if u64::from_le_bytes(stored) != expected {
            return Err(invalid("checksum mismatch"));
        }

        // Nothing is decoded until the checksum has passed.
        let table = Table::from_parts(pages, table_len);
        let (mut free_dirs, mut root_ids) = (Vec::new(), Vec::new());
        table.for_each(|id, dir| match dir.parent {
            FREE => free_dirs.push(id),
            NONE => root_ids.push(id),
            _ => {}
        });
        Ok(Self {
            key: HashKey::from_bytes(key),
            positions,
            table,
            free_dirs,
            root_ids,
            names: Names::from_parts(name_blocks, starts, name_tail, tail_start, name_count),
            merged_count,
            blocks: Blocks::from_parts(sealed, tail),
            entries,
            ..Self::default()
        })
    }
}
