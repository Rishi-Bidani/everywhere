//! The boot sector: where the MFT starts and how big things are.

use super::bytes::{u16_at, u64_at};

const MAX_CLUSTER: u64 = 2 * 1024 * 1024;

#[derive(Debug, Clone, Copy)]
pub struct Geometry {
    pub cluster: u64,
    pub record: usize,
    pub clusters: u64,
    /// Byte offset of record 0.
    pub mft: u64,
}

impl Geometry {
    pub fn parse(boot: &[u8]) -> Option<Self> {
        if boot.get(3..11)? != b"NTFS    " {
            return None;
        }
        let sector = u16_at(boot, 0x0b)? as u64;
        if !matches!(sector, 512 | 1024 | 2048 | 4096) {
            return None;
        }
        // Clusters over 64 KB are stored as a negative power of two.
        let per_cluster = match *boot.get(0x0d)? {
            count @ 1..=0x80 => count as u64,
            power => 1u64.checked_shl(256 - power as u32)?,
        };
        let cluster = sector.checked_mul(per_cluster)?;
        if !cluster.is_power_of_two() || cluster > MAX_CLUSTER {
            return None;
        }

        let record = match *boot.get(0x40)? as i8 {
            clusters @ 1.. => cluster.checked_mul(clusters as u64)?,
            power @ ..0 => 1u64.checked_shl((power as i32).unsigned_abs())?,
            0 => return None,
        };
        if !matches!(record, 1024 | 2048 | 4096) {
            return None;
        }

        let clusters = u64_at(boot, 0x28)? / per_cluster;
        let mft_cluster = u64_at(boot, 0x30)?;
        if mft_cluster >= clusters || clusters.checked_mul(cluster).is_none() {
            return None;
        }
        Some(Self { cluster, record: record as usize, clusters, mft: mft_cluster * cluster })
    }
}
