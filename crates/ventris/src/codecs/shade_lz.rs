//! ShadeEngine LZ77 + RLE compression, used by Warship Gunner 2 Portable (PlayStation Portable).
//!
//! Disassembled from the game's decompressor at `0x08961074`. A stream optionally starts with a
//! 12-byte header whose first four bytes are `FC AA 55 A7` (skipped by the decompressor), followed
//! by command bytes until `0x00`:
//!
//! - `0x00`: end of stream.
//! - `0x01..=0x1F`: copy `cmd` literal bytes.
//! - `0x20..=0x3F`: read next byte `b2`; copy `((cmd & 0x1F) << 8) | b2` literal bytes.
//! - `0x40..=0x4F`: read `val`; repeat `val` `(cmd & 0x0F) + 4` times.
//! - `0x50..=0x5F`: read `b2`, `val`; repeat `val` `(((cmd & 0x0F) << 8) | b2) + 4` times.
//! - `0x80..=0xFF`: read `b2`; back-reference of `dist = ((cmd & 0x1F) << 8) | b2` bytes back and
//!   `len = ((cmd >> 5) & 3) + 4` bytes (4..=7), supporting overlapping copies. Immediately
//!   following a back-reference, any number of `0x60..=0x7F` continuation bytes extend the same
//!   copy by `c & 0x1F` bytes each.

use crate::error::{Error, Result};

const MAGIC: [u8; 4] = [0xFC, 0xAA, 0x55, 0xA7];
const MAX_DIST: usize = 0x1FFF;
const MAX_LIT: usize = 0x1FFF;
const MAX_RLE: usize = 0x0FFF + 4;
const MAX_MATCH: usize = 7 + 31 * 16;

fn codec_error(message: impl Into<String>) -> Error {
    Error::Image(message.into())
}

/// Decompress a ShadeEngine LZ/RLE stream.
pub fn decompress(data: &[u8]) -> Result<Vec<u8>> {
    let mut i = if data.len() >= 12 && data[..4] == MAGIC { 12 } else { 0 };
    let mut out = Vec::new();
    while i < data.len() {
        let cmd = data[i];
        i += 1;
        if cmd == 0 {
            return Ok(out);
        }
        if cmd & 0x80 != 0 {
            if i >= data.len() {
                return Err(codec_error("shade_lz: truncated back-reference"));
            }
            let b2 = data[i];
            i += 1;
            let dist = (usize::from(cmd & 0x1F) << 8) | usize::from(b2);
            let length = usize::from((cmd >> 5) & 3) + 4;
            if dist == 0 || dist > out.len() {
                return Err(codec_error(format!(
                    "shade_lz: back-reference distance {dist} out of bounds at output {}",
                    out.len()
                )));
            }
            let mut src = out.len() - dist;
            for _ in 0..length {
                let byte = out[src];
                out.push(byte);
                src += 1;
            }
            while i < data.len() && (data[i] & 0xE0) == 0x60 {
                let extra = usize::from(data[i] & 0x1F);
                i += 1;
                for _ in 0..extra {
                    let byte = out[src];
                    out.push(byte);
                    src += 1;
                }
            }
        } else if cmd & 0x40 != 0 {
            let length = if cmd & 0x10 != 0 {
                if i >= data.len() {
                    return Err(codec_error("shade_lz: truncated long RLE length"));
                }
                let b2 = data[i];
                i += 1;
                ((usize::from(cmd & 0x0F) << 8) | usize::from(b2)) + 4
            } else {
                usize::from(cmd & 0x0F) + 4
            };
            if i >= data.len() {
                return Err(codec_error("shade_lz: truncated RLE value"));
            }
            let val = data[i];
            i += 1;
            out.resize(out.len() + length, val);
        } else if cmd & 0x20 != 0 {
            if i >= data.len() {
                return Err(codec_error("shade_lz: truncated long literal length"));
            }
            let b2 = data[i];
            i += 1;
            let length = (usize::from(cmd & 0x1F) << 8) | usize::from(b2);
            let end = i.checked_add(length).ok_or_else(|| codec_error("shade_lz: literal length overflow"))?;
            if end > data.len() {
                return Err(codec_error("shade_lz: truncated long literal payload"));
            }
            out.extend_from_slice(&data[i..end]);
            i = end;
        } else {
            let length = usize::from(cmd & 0x1F);
            let end = i + length;
            if end > data.len() {
                return Err(codec_error("shade_lz: truncated short literal payload"));
            }
            out.extend_from_slice(&data[i..end]);
            i = end;
        }
    }
    Ok(out)
}

fn flush_literals(out: &mut Vec<u8>, data: &[u8], start: usize, end: usize) {
    let mut pos = start;
    while pos < end {
        let chunk = (end - pos).min(MAX_LIT);
        if chunk <= 31 {
            out.push(chunk as u8);
        } else {
            out.push(0x20 | ((chunk >> 8) as u8));
            out.push((chunk & 0xFF) as u8);
        }
        out.extend_from_slice(&data[pos..pos + chunk]);
        pos += chunk;
    }
}

/// Compress bytes into a valid ShadeEngine LZ/RLE stream terminated by `0x00`.
pub fn compress(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 2 + 16);
    let n = data.len();
    // 16K direct-mapped hash table for 4-byte prefixes; holds previous offset + 1 (0 = empty).
    let mut head = vec![0u32; 1 << 14];
    let hash4 = |pos: usize| -> usize {
        let v = u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
        ((v.wrapping_mul(0x9E37_79B1)) >> 18) as usize
    };

    let mut i = 0;
    let mut lit_start = 0;
    while i < n {
        // Check RLE run (4..=4099 bytes).
        let byte = data[i];
        let max_rle = (n - i).min(MAX_RLE);
        let mut run = 1;
        while run < max_rle && data[i + run] == byte {
            run += 1;
        }
        if run >= 4 {
            flush_literals(&mut out, data, lit_start, i);
            let rem = run - 4;
            if rem <= 15 {
                out.push(0x40 | (rem as u8));
            } else {
                out.push(0x50 | ((rem >> 8) as u8));
                out.push((rem & 0xFF) as u8);
            }
            out.push(byte);
            i += run;
            lit_start = i;
            continue;
        }

        // Check LZ77 match (distance 1..=8191, length >= 4).
        if i + 4 <= n {
            let slot = hash4(i);
            let prev_plus_one = head[slot];
            head[slot] = (i + 1) as u32;
            if prev_plus_one != 0 {
                let prev = (prev_plus_one - 1) as usize;
                let dist = i - prev;
                if (1..=MAX_DIST).contains(&dist) {
                    let max_m = (n - i).min(MAX_MATCH);
                    let mut mlen = 0;
                    while mlen < max_m && data[prev + mlen] == data[i + mlen] {
                        mlen += 1;
                    }
                    if mlen >= 4 {
                        flush_literals(&mut out, data, lit_start, i);
                        let base = mlen.min(7);
                        out.push(0x80 | (((base - 4) as u8) << 5) | ((dist >> 8) as u8));
                        out.push((dist & 0xFF) as u8);
                        let mut rem = mlen - base;
                        while rem > 0 {
                            let step = rem.min(31);
                            out.push(0x60 | (step as u8));
                            rem -= step;
                        }
                        i += mlen;
                        lit_start = i;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }

    flush_literals(&mut out, data, lit_start, n);
    out.push(0);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_literals_rle_and_lz_matches() {
        let cases: Vec<Vec<u8>> = vec![
            vec![],
            b"hello".to_vec(),
            vec![0xAB; 500],
            b"ABCDEFGH".repeat(40),
            (0..=255u8).cycle().take(10_000).collect(),
            [b"header!".as_slice(), &vec![0u8; 4500], b"Warship Gunner 2 Portable ".repeat(120).as_slice()].concat(),
        ];
        for original in cases {
            let compressed = compress(&original);
            assert_eq!(decompress(&compressed).unwrap(), original);
        }
    }

    #[test]
    fn skips_optional_magic_header_and_handles_overlapping_lz() {
        // 12-byte magic header + 2 literals "AB" + back-ref dist=2, len=6 + continuation +3 -> "ABABABABABA"
        let stream = [
            0xFC, 0xAA, 0x55, 0xA7, 0, 0, 0, 0, 0, 0, 0, 0, // header
            0x02, b'A', b'B', // 2 literals
            0xC0, 0x02, // back-ref dist=2, len=6
            0x63, // extend by 3
            0x00, // end
        ];
        assert_eq!(decompress(&stream).unwrap(), b"ABABABABABA");
    }
}
