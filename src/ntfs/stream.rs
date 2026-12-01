//! The MFT as one continuous stream, however fragmented it is on disk.

use std::io;

use super::boot::Geometry;
use super::bytes::{Reference, u16_at, u32_at, u64_at};
use super::record::{ATTRIBUTE_LIST, DATA, Parsed, Record};
use super::{Disk, corrupt};

const MAX_ATTRIBUTE_LIST: u64 = 4 * 1024 * 1024;
const MAX_EXTENTS: usize = 1 << 20;

#[derive(Debug, Clone, Copy)]
struct Extent {
    vcn: u64,
    lcn: u64,
    clusters: u64,
}

pub struct Mft<'d, D: Disk> {
    disk: &'d D,
    geometry: Geometry,
    extents: Vec<Extent>,
    len: u64,
}

impl<'d, D: Disk> Mft<'d, D> {
    pub fn open(disk: &'d D) -> io::Result<Self> {
        let mut boot = vec![0; 4096];
        disk.read_at(0, &mut boot)?;
        let geometry = Geometry::parse(&boot).ok_or_else(|| corrupt("not an NTFS volume"))?;

        let mut bytes = vec![0; geometry.record];
        disk.read_at(geometry.mft, &mut bytes)?;
        let Parsed::Used(first) = Record::parse(&mut bytes) else { return Err(corrupt("unreadable $MFT record")) };

        let data = first
            .attributes()
            .filter(|a| a.kind == DATA && a.is_unnamed())
            .find_map(|a| a.non_resident().filter(|piece| piece.first_vcn == 0))
            .ok_or_else(|| corrupt("$MFT has no data"))?;
        let mut mft = Self { disk, geometry, extents: Vec::new(), len: data.initialized.min(data.size) };
        mft.add_runs(0, data.runs)?;

        // A very fragmented MFT continues its run list in other records of itself.
        if let Some(list) = first.attributes().find(|a| a.kind == ATTRIBUTE_LIST) {
            let list = match list.value() {
                Some(value) => value.to_vec(),
                None => mft.read_list(list.non_resident().ok_or_else(|| corrupt("bad attribute list"))?)?,
            };
            mft.follow_list(&list)?;
        }
        if mft.covered() < mft.len {
            return Err(corrupt("$MFT run list is incomplete"));
        }
        Ok(mft)
    }

    pub fn record_size(&self) -> usize {
        self.geometry.record
    }

    pub fn records(&self) -> u64 {
        self.len / self.geometry.record as u64
    }

    pub fn fragments(&self) -> usize {
        self.extents.len()
    }

    fn covered(&self) -> u64 {
        self.extents.last().map_or(0, |e| (e.vcn + e.clusters).saturating_mul(self.geometry.cluster))
    }

    fn add_runs(&mut self, first_vcn: u64, runs: &[u8]) -> io::Result<()> {
        if first_vcn != self.extents.last().map_or(0, |e| e.vcn + e.clusters) {
            return Err(corrupt("$MFT runs are out of order"));
        }
        self.extents.extend(decode_runs(first_vcn, runs, &self.geometry)?);
        if self.extents.len() > MAX_EXTENTS {
            return Err(corrupt("$MFT has too many fragments"));
        }
        Ok(())
    }

    fn read_list(&self, list: super::record::NonResident) -> io::Result<Vec<u8>> {
        let extents = decode_runs(0, list.runs, &self.geometry)?;
        let covered: u64 = extents.iter().map(|e| e.clusters.saturating_mul(self.geometry.cluster)).sum();
        if list.size > MAX_ATTRIBUTE_LIST || list.size > covered {
            return Err(corrupt("bad attribute list size"));
        }
        // Whole sectors, as raw volumes insist on.
        let mut out = vec![0; (list.size as usize).next_multiple_of(4096).min(covered as usize)];
        read_extents(self.disk, &self.geometry, &extents, 0, &mut out)?;
        out.truncate(list.size as usize);
        Ok(out)
    }

    fn follow_list(&mut self, list: &[u8]) -> io::Result<()> {
        let mut pieces: Vec<(u64, Reference)> = Vec::new();
        let mut at = 0;
        while let (Some(kind), Some(len)) = (u32_at(list, at), u16_at(list, at + 4)) {
            if len == 0 {
                break;
            }
            if kind == DATA
                && list.get(at + 6) == Some(&0)
                && let (Some(vcn), Some(holder)) = (u64_at(list, at + 8), Reference::at(list, at + 0x10))
                && vcn > 0
            {
                pieces.push((vcn, holder));
            }
            at += len as usize;
        }
        pieces.sort_unstable_by_key(|&(vcn, _)| vcn);

        let mut bytes = vec![0; self.geometry.record];
        for (vcn, holder) in pieces {
            let offset =
                holder.record.checked_mul(self.geometry.record as u64).ok_or_else(|| corrupt("bad record number"))?;
            // Each piece lives in the part of the MFT mapped by those before it.
            self.read(offset, &mut bytes)?;
            let Parsed::Used(record) = Record::parse(&mut bytes) else { return Err(corrupt("bad $MFT extension")) };
            if record.sequence != holder.sequence {
                return Err(corrupt("stale $MFT extension"));
            }
            let piece = record
                .attributes()
                .filter(|a| a.kind == DATA && a.is_unnamed())
                .find_map(|a| a.non_resident().filter(|piece| piece.first_vcn == vcn))
                .ok_or_else(|| corrupt("missing $MFT extension"))?;
            self.add_runs(vcn, piece.runs)?;
        }
        Ok(())
    }

    pub fn read(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        read_extents(self.disk, &self.geometry, &self.extents, offset, out)
    }
}

fn read_extents(
    disk: &impl Disk,
    geometry: &Geometry,
    extents: &[Extent],
    mut offset: u64,
    mut out: &mut [u8],
) -> io::Result<()> {
    while !out.is_empty() {
        let vcn = offset / geometry.cluster;
        let after = extents.partition_point(|e| e.vcn <= vcn);
        let extent = after
            .checked_sub(1)
            .map(|at| extents[at])
            .filter(|e| vcn - e.vcn < e.clusters)
            .ok_or_else(|| corrupt("read past the mapped runs"))?;
        let within = offset - extent.vcn * geometry.cluster;
        let len = (out.len() as u64).min(extent.clusters * geometry.cluster - within) as usize;
        let (now, rest) = std::mem::take(&mut out).split_at_mut(len);
        disk.read_at(extent.lcn * geometry.cluster + within, now)?;
        offset += len as u64;
        out = rest;
    }
    Ok(())
}

fn decode_runs(mut vcn: u64, runs: &[u8], geometry: &Geometry) -> io::Result<Vec<Extent>> {
    let mut out = Vec::new();
    let (mut at, mut lcn) = (0usize, 0i64);
    loop {
        let header = *runs.get(at).ok_or_else(|| corrupt("unterminated run list"))?;
        if header == 0 {
            return Ok(out);
        }
        let (len_size, offset_size) = ((header & 0xf) as usize, (header >> 4) as usize);
        // No offset means a sparse run, which metadata never has.
        if !(1..=8).contains(&len_size) || !(1..=8).contains(&offset_size) {
            return Err(corrupt("bad run"));
        }
        let field = runs.get(at + 1..at + 1 + len_size + offset_size).ok_or_else(|| corrupt("cut-off run"))?;
        at += 1 + len_size + offset_size;

        let mut word = [0; 8];
        word[..len_size].copy_from_slice(&field[..len_size]);
        let clusters = u64::from_le_bytes(word);

        let delta = &field[len_size..];
        word = [if delta[offset_size - 1] & 0x80 != 0 { 0xff } else { 0 }; 8];
        word[..offset_size].copy_from_slice(delta);
        lcn = lcn.checked_add(i64::from_le_bytes(word)).ok_or_else(|| corrupt("run overflows"))?;

        let inside = |start: u64| start.checked_add(clusters).is_some_and(|end| end <= geometry.clusters);
        if lcn < 0 || clusters == 0 || !inside(lcn as u64) || !inside(vcn) {
            return Err(corrupt("run outside the volume"));
        }
        out.push(Extent { vcn, lcn: lcn as u64, clusters });
        vcn += clusters;
    }
}
