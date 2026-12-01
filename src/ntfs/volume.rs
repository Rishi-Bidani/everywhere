//! A raw, read-only handle to a mounted volume. Opening one needs administrator rights.

use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::sync::Mutex;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::IO::{OVERLAPPED, OVERLAPPED_0, OVERLAPPED_0_0};

use super::Disk;

const ALIGN: usize = 4096;

pub struct Volume {
    file: std::fs::File,
    /// Unbuffered reads need aligned memory.
    bounce: Mutex<Vec<u8>>,
}

impl Volume {
    /// Takes a drive letter and nothing more, so no caller can steer it to another path.
    pub fn open(letter: char) -> io::Result<Self> {
        if !letter.is_ascii_alphabetic() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a drive letter"));
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
            // Unbuffered, so gigabytes of MFT don't push everything else out of the system cache.
            .custom_flags(FILE_FLAG_NO_BUFFERING.0)
            .open(format!(r"\\.\{}:", letter.to_ascii_uppercase()))?;
        Ok(Self { file, bounce: Mutex::new(Vec::new()) })
    }
}

impl Disk for Volume {
    fn read_at(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        let start = offset - offset % ALIGN as u64;
        let skip = (offset - start) as usize;
        let len = (skip + out.len()).next_multiple_of(ALIGN);

        let mut bounce = self.bounce.lock().unwrap();
        if bounce.len() < len + ALIGN {
            *bounce = vec![0; len + ALIGN];
        }
        let pad = bounce.as_ptr().align_offset(ALIGN);
        let aligned = &mut bounce[pad..pad + len];

        let mut at = OVERLAPPED {
            Anonymous: OVERLAPPED_0 {
                Anonymous: OVERLAPPED_0_0 { Offset: start as u32, OffsetHigh: (start >> 32) as u32 },
            },
            ..Default::default()
        };
        let mut got = 0;
        // SAFETY: the handle is synchronous, so the buffer and OVERLAPPED outlive the read.
        unsafe { ReadFile(HANDLE(self.file.as_raw_handle()), Some(aligned), Some(&mut got), Some(&mut at)) }
            .map_err(|e| io::Error::other(e.to_string()))?;
        if (got as usize) < skip + out.len() {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        out.copy_from_slice(&aligned[skip..skip + out.len()]);
        Ok(())
    }
}
