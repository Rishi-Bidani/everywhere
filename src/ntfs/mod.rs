//! Reads the NTFS master file table directly.
//!
//! This is meant to run elevated on bytes that could come from any disk, so it only reads, checks
//! every offset, and returns errors for nonsense instead of panicking.

mod boot;
mod bytes;
mod record;
mod snapshot;
mod stream;
mod volume;

use std::io;

pub use snapshot::{Entry, Snapshot, Stats};
pub use volume::Volume;

/// Something that can be read at byte offsets: a volume, or an image in tests.
pub trait Disk {
    fn read_at(&self, offset: u64, out: &mut [u8]) -> io::Result<()>;
}

impl Disk for [u8] {
    fn read_at(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        let bytes = usize::try_from(offset)
            .ok()
            .and_then(|start| self.get(start..start.checked_add(out.len())?))
            .ok_or(io::ErrorKind::UnexpectedEof)?;
        out.copy_from_slice(bytes);
        Ok(())
    }
}

impl Disk for Vec<u8> {
    fn read_at(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        self.as_slice().read_at(offset, out)
    }
}

fn corrupt(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}
