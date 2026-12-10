//! ShadeEngine `.BIN` archive reader and repacker (`DAT.BIN`, `BEV.BIN`, `CHR.BIN`).
//!
//! Each archive starts with a 20-byte header followed by `count` 32-bit packed table entries:
//!
//! - `0x00`: `count` (`u32`, number of entries, 1-based in the game's table)
//! - `0x04`: `offset_unit` (`u32`, always `0x800` = 2048 bytes)
//! - `0x08`: `size_unit` (`u32`, `4`, `8`, or `16` bytes)
//! - `0x0C`: `offset_shift` (`u32`, `16`, `17`, or `18`)
//! - `0x10`: `size_mask` (`u32`, `(1 << offset_shift) - 1`)
//! - `0x14 + (idx - 1) * 4`: packed `u32` where `offset = (word >> offset_shift) * offset_unit`
//!   and `size = (word & size_mask) * size_unit` (`idx` runs `1..=count`).
//!
//! Every entry is a ShadeEngine LZ/RLE compressed stream. Repacking keeps untouched entries'
//! compressed bytes verbatim; when no entry changes, the original file is not rewritten at all.

use std::collections::BTreeMap;

use crate::error::{Error, Result};

fn archive_error<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Image(message.into()))
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

/// Parsed header and entry spans of a ShadeEngine `.BIN` archive.
#[derive(Clone, Debug)]
pub struct BinArchive {
    pub count: usize,
    pub offset_unit: u32,
    pub size_unit: u32,
    pub offset_shift: u32,
    pub size_mask: u32,
    /// `(offset, size)` in bytes for each 1-based entry `1..=count` (stored 0-based here).
    pub spans: Vec<(usize, usize)>,
}

impl BinArchive {
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 20 {
            return archive_error("ShadeEngine archive is shorter than its 20-byte header");
        }
        let count = u32_at(data, 0) as usize;
        let offset_unit = u32_at(data, 4);
        let size_unit = u32_at(data, 8);
        let offset_shift = u32_at(data, 12);
        let size_mask = u32_at(data, 16);
        if offset_unit == 0 || size_unit == 0 || offset_shift >= 32 {
            return archive_error("ShadeEngine archive header has invalid unit or shift");
        }
        let table_end = 20usize
            .checked_add(
                count.checked_mul(4).ok_or_else(|| Error::Image("ShadeEngine archive entry count overflow".into()))?,
            )
            .ok_or_else(|| Error::Image("ShadeEngine archive header overflow".into()))?;
        if table_end > data.len() {
            return archive_error("ShadeEngine archive header extends past end of file");
        }
        let mut spans = Vec::with_capacity(count);
        for i in 0..count {
            let word = u32_at(data, 20 + i * 4);
            let offset = (word >> offset_shift) as usize * offset_unit as usize;
            let size = (word & size_mask) as usize * size_unit as usize;
            let end = offset.checked_add(size).ok_or_else(|| Error::Image("ShadeEngine entry span overflow".into()))?;
            if end > data.len() {
                return archive_error(format!(
                    "ShadeEngine archive entry {} ({offset:#x}..{end:#x}) exceeds file size {:#x}",
                    i + 1,
                    data.len()
                ));
            }
            spans.push((offset, size));
        }
        Ok(Self { count, offset_unit, size_unit, offset_shift, size_mask, spans })
    }

    /// Raw (compressed) bytes of 1-based entry `index`.
    pub fn entry<'a>(&self, data: &'a [u8], index: usize) -> Result<&'a [u8]> {
        let Some(&(offset, size)) = index.checked_sub(1).and_then(|i| self.spans.get(i)) else {
            return archive_error(format!("ShadeEngine archive has no entry {index} (count {})", self.count));
        };
        Ok(&data[offset..offset + size])
    }

    /// Rebuild the archive, replacing any 1-based entries in `changed` and keeping the rest verbatim.
    pub fn repack(&self, original: &[u8], changed: &BTreeMap<usize, Vec<u8>>) -> Result<Vec<u8>> {
        if changed.is_empty() {
            return Ok(original.to_vec());
        }
        let off_u = self.offset_unit as usize;
        let sz_u = self.size_unit as usize;
        let hdr_len = 20 + self.count * 4;
        let first_unit = hdr_len.div_ceil(off_u);
        let mut out = vec![0u8; first_unit * off_u];
        let mut words = Vec::with_capacity(self.count);
        let max_unit = (1u64 << (32 - self.offset_shift)) - 1;

        for idx in 1..=self.count {
            let cur_unit = out.len() / off_u;
            if (cur_unit as u64) > max_unit {
                return archive_error(format!(
                    "ShadeEngine archive outgrew its {}-bit sector field at entry {idx}",
                    32 - self.offset_shift
                ));
            }
            let blob = match changed.get(&idx) {
                Some(new_bytes) => new_bytes.as_slice(),
                None => self.entry(original, idx)?,
            };
            let padded_len = blob.len().next_multiple_of(sz_u);
            let sz_units = padded_len / sz_u;
            if sz_units > self.size_mask as usize {
                return archive_error(format!(
                    "ShadeEngine archive entry {idx} ({padded_len} bytes) exceeds max size {} bytes",
                    (self.size_mask as usize) * sz_u
                ));
            }
            let word = ((cur_unit as u32) << self.offset_shift) | (sz_units as u32);
            words.push(word);
            out.extend_from_slice(blob);
            out.resize(out.len() + (padded_len - blob.len()), 0);
            let next_aligned = out.len().next_multiple_of(off_u);
            out.resize(next_aligned, 0);
        }

        out[0..4].copy_from_slice(&(self.count as u32).to_le_bytes());
        out[4..8].copy_from_slice(&self.offset_unit.to_le_bytes());
        out[8..12].copy_from_slice(&self.size_unit.to_le_bytes());
        out[12..16].copy_from_slice(&self.offset_shift.to_le_bytes());
        out[16..20].copy_from_slice(&self.size_mask.to_le_bytes());
        for (i, word) in words.into_iter().enumerate() {
            out[20 + i * 4..24 + i * 4].copy_from_slice(&word.to_le_bytes());
        }
        Ok(out)
    }
}
