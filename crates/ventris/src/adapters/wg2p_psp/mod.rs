//! Warship Gunner 2 Portable (PlayStation Portable, Japan, `ULJM-05553`, version 1.01).
//!
//! # Disc layout and archives
//!
//! The game opens its data archives by ISO 9660 path under `PSP_GAME/USRDIR/` via `sceIoOpen`,
//! with no hardcoded disc LBAs, so rebuilding a grown archive and relocating it to the end of the
//! ISO with [`psp::write_image`] works without touching the encrypted `EBOOT.BIN`.
//!
//! All data archives (`DAT.BIN`, `BEV.BIN`, `CHR.BIN`, etc.) share the ShadeEngine `.BIN` table
//! layout parsed in `0x08807cc0`: a 20-byte header `(count, offset_unit, size_unit, offset_shift,
//! size_mask)` followed by `count` packed `u32` words (1-based) where
//! `offset = (word >> offset_shift) * offset_unit` and `size = (word & size_mask) * size_unit`.
//! Every entry is compressed with the ShadeEngine LZ77 + RLE codec at `0x08961074`
//! ([`crate::codecs::shade_lz`]).
//!
//! # Text bodies
//!
//! - **Menus and data lists (`menus`: `dat-14`..`dat-43`)**: 18 plain ShadeEngine string tables in
//!   `DAT.BIN`. Each decompresses to `(count, body_size, pool_start)` followed by `count`
//!   `(offset, elem_count)` pairs and a 4-byte zero relocation count. Text entries (`elem_count == 1`)
//!   are NUL-terminated Shift-JIS strings padded to 4 bytes; a few tables carry binary structs at
//!   their tail (e.g. `dat-19` entries 139..143, `dat-42` entries 176..184), which are preserved
//!   verbatim with updated offsets.
//! - **Interactive tutorials (`tutorials`: `dat-27`, `dat-38`, `dat-40`)**: 3 relocated `DAT.BIN`
//!   tables using the same header plus a tail relocation table `(reloc_count, reloc_offsets...)`.
//!   Direct entries (`elem_count == 1`) are strings; multi entries (`elem_count > 1`) hold pointer
//!   arrays whose relocated `u32` slots point to NUL-terminated strings within the same entry.
//! - **Ship blueprint names (`ships`: `ships-28`, `ships-29`, `ships-30`, `ships-39`)**: fixed-size
//!   ship records (`2048` bytes in `DAT.BIN[28]`, `1688` bytes in `DAT.BIN[29, 30, 39]`) where byte
//!   0 is `0x02` and bytes `1..26` hold a NUL-terminated Shift-JIS ship name (24 bytes max).
//! - **Story, briefings, objectives, narration, and radio dialogue (`story`: `bev-339`..`bev-422`)**:
//!   84 structured script files in `BEV.BIN` (`nblocks: u32`, then blocks of `(btype, item_cnt,
//!   pad, extra)` + `extra * 4` header bytes + 4-byte-aligned `item_cnt` type bytes + `item_cnt`
//!   items of `12-byte header` + 4-byte-aligned NUL-terminated Shift-JIS string, ending with a
//!   4-byte zero terminator). Item code `0x01` holds internal mission IDs (`FAR_C_010`, etc.) and
//!   is kept untouched; codes `0x02`, `0x09`, `0x0A`, `0x0B`, `0x0C`, `0x0D`, `0x10`, `0x22` hold
//!   translatable mission titles, objectives, instructions, dialogue, narration, and status labels.
//!
//! # Encoding and font
//!
//! Text is Shift-JIS (JIS X 0208 + CP932 row 13 NEC specials + the 104 extra kanji at
//! `0x089d9f50`) with native half-width ASCII (`0x20..=0x7E`) and inline ASCII formatting tags
//! (`#c...`, `#U...`, `~p...`, etc.). The renderer (`0x0881a4c8` / `0x08978910`) draws glyphs on
//! demand from `CHR.BIN[1]`, which holds 4,389 individually compressed 24×25 4bpp bitmaps:
//! half-width ASCII sits natively at `693..=787`, and the unused `#h` serif bank (`821..=884`,
//! plus `788`) maps directly to single-byte half-width codes `0xA0..=0xDF` and `0x7F`, giving 65
//! free half-width slots for accented Latin characters without modifying `EBOOT.BIN`. Non-Latin
//! characters lacking a native JIS glyph use unused 2-byte Shift-JIS slots in `CHR.BIN[1]`.
//!
//! # UMD stream cache (`MCB0.BLN` / `MCB1.BLN`)
//!
//! The disc ships a 308 MiB pre-bundled read cache (`MCB1.BLN`) indexed by an 8 KiB directory
//! (`MCB0.BLN`, 576 12-byte entries loaded by `0x0896fd58`). When a scene loads, the game checks
//! cached `(archive_id, offset)` pairs in `MCB1.BLN` before reading the `.BIN` archives; stale
//! cache hits would hide in-place edits, and cache misses when `CHR.BIN` offsets shift overflow
//! the cache staging buffer. Clearing `MCB0.BLN` to zeros whenever any archive is rebuilt disables
//! the pre-baked cache cleanly so every modified entry is loaded directly from its `.BIN` file.

mod archive;
mod codec;
mod font;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

use crate::adapter::{Adapter, BuildOptions, Built, CatalogueEntry, Release, TextKind};
use crate::codecs::shade_lz;
use crate::error::{Error, Result, text_error};
use crate::platform::{Image, Platform};
use crate::platforms::psp::{self, Disc};
use crate::script::{self, Pack, Script};
use crate::text::plain_characters;

type Section = BTreeMap<u32, String>;
type RawScript = BTreeMap<String, BTreeMap<u32, Vec<u8>>>;

use archive::BinArchive;
use font::GameFont;

pub const ID: &str = "wg2p-psp";
pub const NAME: &str = "Warship Gunner 2 Portable (PlayStation Portable, Japan)";
pub const ROM_SHA1: &str = "d61cc5d2a1004042149f0780ff05d1e9fae35c99";
pub const ROM_SIZE: u64 = 894_828_544;
pub const SOURCE_LANGUAGE: &str = "ja";

const DAT_PATH: &str = "PSP_GAME/USRDIR/DAT.BIN";
const BEV_PATH: &str = "PSP_GAME/USRDIR/BEV.BIN";
const CHR_PATH: &str = "PSP_GAME/USRDIR/CHR.BIN";
const MCB0_PATH: &str = "PSP_GAME/USRDIR/MCB0.BLN";

const SHIP_NAME_MAX: usize = 24;

/// Plain `DAT.BIN` string tables: `(section_name, 1-based entry index, number of leading text entries)`.
const PLAIN_DAT_TABLES: &[(&str, usize, usize)] = &[
    ("dat-14", 14, 78),
    ("dat-15", 15, 1299),
    ("dat-16", 16, 1661),
    ("dat-17", 17, 30),
    ("dat-18", 18, 334),
    ("dat-19", 19, 139),
    ("dat-20", 20, 192),
    ("dat-21", 21, 80),
    ("dat-22", 22, 68),
    ("dat-23", 23, 94),
    ("dat-24", 24, 42),
    ("dat-25", 25, 74),
    ("dat-26", 26, 27),
    ("dat-32", 32, 512),
    ("dat-36", 36, 1065),
    ("dat-37", 37, 1906),
    ("dat-42", 42, 176),
    ("dat-43", 43, 36),
];

/// Relocated `DAT.BIN` string-array tables: `(section_name, 1-based entry index)`.
const RELOC_DAT_TABLES: &[(&str, usize)] = &[("dat-27", 27), ("dat-38", 38), ("dat-40", 40)];

/// Fixed-slot ship blueprint tables in `DAT.BIN`: `(section_name, 1-based entry index, record stride)`.
const SHIP_TABLES: &[(&str, usize, usize)] =
    &[("ships-28", 28, 2048), ("ships-29", 29, 1688), ("ships-30", 30, 1688), ("ships-39", 39, 1688)];

/// Range of `BEV.BIN` Format B story/mission/briefing/radio script entries (1-based, inclusive).
const BEV_STORY_START: usize = 339;
const BEV_STORY_END: usize = 422;

fn u16_at(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

fn is_menu_section(name: &str) -> bool {
    PLAIN_DAT_TABLES.iter().any(|&(s, _, _)| s == name)
}

fn is_tutorial_section(name: &str) -> bool {
    RELOC_DAT_TABLES.iter().any(|&(s, _)| s == name)
}

fn is_ship_section(name: &str) -> bool {
    SHIP_TABLES.iter().any(|&(s, _, _)| s == name)
}

fn is_story_section(name: &str) -> bool {
    name.strip_prefix("bev-")
        .and_then(|n| n.parse::<usize>().ok())
        .is_some_and(|idx| (BEV_STORY_START..=BEV_STORY_END).contains(&idx))
}

static KINDS: &[TextKind] = &[
    TextKind {
        insert: true,
        grow: true,
        new_characters: true,
        limits: "strings may grow freely; keep inline # and ~ formatting tags as written",
        trial: Some(("dat-17.2", "dat-17.8")),
        ..TextKind::new("menus", is_menu_section)
    },
    TextKind {
        insert: true,
        grow: true,
        new_characters: true,
        limits: "strings may grow freely; keep inline # and ~ formatting tags as written",
        trial: Some(("dat-38.1", "dat-38.2")),
        ..TextKind::new("tutorials", is_tutorial_section)
    },
    TextKind {
        insert: true,
        grow: false,
        new_characters: true,
        limits: "each ship name fits in 24 bytes (24 narrow Latin letters, or 12 Japanese characters)",
        trial: Some(("ships-28.0", "ships-28.3")),
        ..TextKind::new("ships", is_ship_section)
    },
    TextKind {
        insert: true,
        grow: true,
        new_characters: true,
        limits: "strings may grow freely; keep inline # formatting tags as written",
        trial: Some(("bev-341.0", "bev-341.2")),
        ..TextKind::new("story", is_story_section)
    },
];

fn load_font(disc: &Disc) -> Result<Arc<GameFont>> {
    disc.keep("wg2p_font", || {
        let chr_raw = disc.read_from(CHR_PATH, 0)?;
        let chr = BinArchive::parse(&chr_raw)?;
        let dec = shade_lz::decompress(chr.entry(&chr_raw, 1)?)?;
        GameFont::parse(dec)
    })
}

fn nul_slice(data: &[u8], start: usize, limit: usize) -> Result<&[u8]> {
    if start > limit || limit > data.len() {
        return Err(Error::Image(format!("string offset {start:#x} out of bounds (limit {limit:#x})")));
    }
    let slice = &data[start..limit];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    Ok(&slice[..end])
}

/// Extract text strings from one plain `DAT.BIN` table (`0..text_count`).
fn extract_plain_dat(dec: &[u8], text_count: usize) -> Result<Section> {
    if dec.len() < 12 {
        return Err(Error::Image("DAT string table is shorter than its header".into()));
    }
    let count = u32_at(dec, 0) as usize;
    let body_size = u32_at(dec, 4) as usize;
    if text_count > count || body_size > dec.len() || 12 + count * 8 > body_size {
        return Err(Error::Image("DAT string table header is out of bounds".into()));
    }
    let mut section = Section::new();
    for i in 0..text_count {
        let off = u32_at(dec, 12 + i * 8) as usize;
        let raw = nul_slice(dec, off, body_size)?;
        section.insert(i as u32, codec::decode(raw));
    }
    Ok(section)
}

/// Rebuild a plain `DAT.BIN` table, replacing any strings present in `changes`.
fn rebuild_plain_dat(
    dec: &[u8],
    text_count: usize,
    changes: &BTreeMap<u32, String>,
    custom: &HashMap<char, Vec<u8>>,
) -> Result<Vec<u8>> {
    let count = u32_at(dec, 0) as usize;
    let body_size = u32_at(dec, 4) as usize;
    let pool_start = 12 + count * 8;
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        entries.push((u32_at(dec, 12 + i * 8) as usize, u32_at(dec, 16 + i * 8)));
    }
    let mut table = Vec::with_capacity(count * 8);
    let mut body = Vec::with_capacity(body_size.saturating_sub(pool_start));
    for i in 0..count {
        let (old_off, fl) = entries[i];
        let next_off = if i + 1 < count { entries[i + 1].0 } else { body_size };
        let new_off = (pool_start + body.len()) as u32;
        table.extend_from_slice(&new_off.to_le_bytes());
        table.extend_from_slice(&fl.to_le_bytes());
        if i < text_count
            && let Some(text) = changes.get(&(i as u32))
        {
            let encoded = codec::encode(text, custom)?;
            body.extend_from_slice(&encoded);
            body.push(0);
            let aligned = body.len().next_multiple_of(4);
            body.resize(aligned, 0);
        } else {
            body.extend_from_slice(&dec[old_off..next_off]);
            let aligned = body.len().next_multiple_of(4);
            body.resize(aligned, 0);
        }
    }
    let new_body_size = (pool_start + body.len()) as u32;
    let mut out = Vec::with_capacity(new_body_size as usize + (dec.len() - body_size));
    out.extend_from_slice(&(count as u32).to_le_bytes());
    out.extend_from_slice(&new_body_size.to_le_bytes());
    out.extend_from_slice(&(pool_start as u32).to_le_bytes());
    out.extend_from_slice(&table);
    out.extend_from_slice(&body);
    out.extend_from_slice(&dec[body_size..]);
    Ok(out)
}

/// Extract direct strings (`fl == 1`) followed by relocated strings (`relocs`) from `dat-27/38/40`.
fn extract_reloc_dat(dec: &[u8]) -> Result<Section> {
    if dec.len() < 16 {
        return Err(Error::Image("relocated DAT table is shorter than its header".into()));
    }
    let count = u32_at(dec, 0) as usize;
    let body_size = u32_at(dec, 4) as usize;
    if body_size + 4 > dec.len() || 12 + count * 8 > body_size {
        return Err(Error::Image("relocated DAT table header is out of bounds".into()));
    }
    let rcnt = u32_at(dec, body_size) as usize;
    if body_size + 4 + rcnt * 4 > dec.len() {
        return Err(Error::Image("relocated DAT table tail is truncated".into()));
    }
    let mut section = Section::new();
    let mut num = 0u32;
    for i in 0..count {
        let off = u32_at(dec, 12 + i * 8) as usize;
        let fl = u32_at(dec, 16 + i * 8);
        if fl == 1 {
            let raw = nul_slice(dec, off, body_size)?;
            section.insert(num, codec::decode(raw));
            num += 1;
        }
    }
    for r in 0..rcnt {
        let slot = u32_at(dec, body_size + 4 + r * 4) as usize;
        if slot + 4 > body_size {
            return Err(Error::Image(format!("relocation slot {slot:#x} out of bounds")));
        }
        let target = u32_at(dec, slot) as usize;
        let raw = nul_slice(dec, target, body_size)?;
        section.insert(num, codec::decode(raw));
        num += 1;
    }
    Ok(section)
}

/// Rebuild a relocated `DAT.BIN` table (`dat-27/38/40`), updating all entry offsets, relocated
/// pointers, and the tail relocation table.
fn rebuild_reloc_dat(dec: &[u8], changes: &BTreeMap<u32, String>, custom: &HashMap<char, Vec<u8>>) -> Result<Vec<u8>> {
    let count = u32_at(dec, 0) as usize;
    let body_size = u32_at(dec, 4) as usize;
    let pool_start = 12 + count * 8;
    let rcnt = u32_at(dec, body_size) as usize;
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        entries.push((u32_at(dec, 12 + i * 8) as usize, u32_at(dec, 16 + i * 8)));
    }
    // Map direct entries -> sequential string number.
    let mut direct_num = HashMap::new();
    let mut num = 0u32;
    for (i, &(_, fl)) in entries.iter().enumerate() {
        if fl == 1 {
            direct_num.insert(i, num);
            num += 1;
        }
    }
    // Map each relocation slot -> (string number, original target offset).
    let mut relocs_by_entry: Vec<Vec<(usize, u32, usize)>> = vec![Vec::new(); count];
    for r in 0..rcnt {
        let slot = u32_at(dec, body_size + 4 + r * 4) as usize;
        let target = u32_at(dec, slot) as usize;
        let owner = (0..count)
            .find(|&i| {
                let start = entries[i].0;
                let end = if i + 1 < count { entries[i + 1].0 } else { body_size };
                slot >= start && slot < end
            })
            .ok_or_else(|| Error::Image(format!("relocation slot {slot:#x} has no owning entry")))?;
        relocs_by_entry[owner].push((slot, num, target));
        num += 1;
    }

    let mut table = Vec::with_capacity(count * 8);
    let mut body = Vec::with_capacity(body_size.saturating_sub(pool_start));
    let mut new_relocs = Vec::with_capacity(rcnt);

    for i in 0..count {
        let (old_off, fl) = entries[i];
        let next_off = if i + 1 < count { entries[i + 1].0 } else { body_size };
        let new_entry_off = pool_start + body.len();
        table.extend_from_slice(&(new_entry_off as u32).to_le_bytes());
        table.extend_from_slice(&fl.to_le_bytes());

        if let Some(&str_num) = direct_num.get(&i) {
            if let Some(text) = changes.get(&str_num) {
                let encoded = codec::encode(text, custom)?;
                body.extend_from_slice(&encoded);
                body.push(0);
            } else {
                body.extend_from_slice(&dec[old_off..next_off]);
            }
            let aligned = body.len().next_multiple_of(4);
            body.resize(aligned, 0);
        } else if relocs_by_entry[i].is_empty() {
            body.extend_from_slice(&dec[old_off..next_off]);
            let aligned = body.len().next_multiple_of(4);
            body.resize(aligned, 0);
        } else {
            // Every relocation slot sits before the earliest target string inside this entry.
            let first_target = relocs_by_entry[i].iter().map(|&(_, _, t)| t).min().unwrap();
            let prefix_len = first_target - old_off;
            let prefix_body_start = body.len();
            body.extend_from_slice(&dec[old_off..first_target]);
            let aligned_prefix = body.len().next_multiple_of(4);
            body.resize(aligned_prefix, 0);

            for &(old_slot, str_num, old_target) in &relocs_by_entry[i] {
                let new_target = (pool_start + body.len()) as u32;
                let encoded = if let Some(text) = changes.get(&str_num) {
                    codec::encode(text, custom)?
                } else {
                    nul_slice(dec, old_target, body_size)?.to_vec()
                };
                body.extend_from_slice(&encoded);
                body.push(0);
                let aligned = body.len().next_multiple_of(4);
                body.resize(aligned, 0);

                let rel_slot = old_slot - old_off;
                debug_assert!(rel_slot + 4 <= prefix_len);
                let body_slot = prefix_body_start + rel_slot;
                body[body_slot..body_slot + 4].copy_from_slice(&new_target.to_le_bytes());
                new_relocs.push((new_entry_off + rel_slot) as u32);
            }
        }
    }

    new_relocs.sort_unstable();
    let new_body_size = (pool_start + body.len()) as u32;
    let mut out = Vec::with_capacity(new_body_size as usize + 4 + new_relocs.len() * 4);
    out.extend_from_slice(&(count as u32).to_le_bytes());
    out.extend_from_slice(&new_body_size.to_le_bytes());
    out.extend_from_slice(&(pool_start as u32).to_le_bytes());
    out.extend_from_slice(&table);
    out.extend_from_slice(&body);
    out.extend_from_slice(&(new_relocs.len() as u32).to_le_bytes());
    for slot in new_relocs {
        out.extend_from_slice(&slot.to_le_bytes());
    }
    Ok(out)
}

/// Extract ship names from a fixed-stride ship blueprint table (`ships-28/29/30/39`).
fn extract_ships(dec: &[u8], stride: usize) -> Result<Section> {
    if !dec.len().is_multiple_of(stride) {
        return Err(Error::Image(format!("ship blueprint table size {} is not a multiple of {stride}", dec.len())));
    }
    let count = dec.len() / stride;
    let mut section = Section::new();
    for i in 0..count {
        let base = i * stride;
        let raw = nul_slice(dec, base + 1, base + 1 + SHIP_NAME_MAX + 1)?;
        section.insert(i as u32, codec::decode(raw));
    }
    Ok(section)
}

/// Rebuild a fixed-stride ship blueprint table with changed ship names.
fn rebuild_ships(
    dec: &[u8],
    stride: usize,
    section_name: &str,
    changes: &BTreeMap<u32, String>,
    custom: &HashMap<char, Vec<u8>>,
) -> Result<Vec<u8>> {
    let mut out = dec.to_vec();
    for (&num, text) in changes {
        let base = (num as usize) * stride;
        if base + stride > out.len() {
            return text_error(format!("{section_name}.{num}: ship record does not exist"));
        }
        let encoded = codec::encode(text, custom)?;
        if encoded.len() > SHIP_NAME_MAX {
            return text_error(format!(
                "{section_name}.{num}: ship name is {} bytes, limit is {SHIP_NAME_MAX} bytes (shorten it)",
                encoded.len()
            ));
        }
        out[base + 1..base + 1 + encoded.len()].copy_from_slice(&encoded);
        out[base + 1 + encoded.len()..base + 1 + SHIP_NAME_MAX + 1].fill(0);
    }
    Ok(out)
}

/// Extract translatable strings from a `BEV.BIN` Format B file (`bev-339`..`bev-422`), skipping
/// internal mission IDs (`code == 0x01`) and empty strings.
fn extract_bev_story(dec: &[u8]) -> Result<Section> {
    if dec.len() < 8 {
        return Err(Error::Image("BEV Format B file is too short".into()));
    }
    let nblocks = u32_at(dec, 0) as usize;
    let mut pos = 4usize;
    let mut section = Section::new();
    let mut num = 0u32;
    for _ in 0..nblocks {
        if pos + 8 > dec.len() {
            return Err(Error::Image("BEV Format B block header truncated".into()));
        }
        let item_cnt = usize::from(u16_at(dec, pos + 2));
        let extra = usize::from(u16_at(dec, pos + 6));
        pos += 8 + extra * 4;
        pos = (pos + item_cnt).next_multiple_of(4);
        for _ in 0..item_cnt {
            if pos + 12 > dec.len() {
                return Err(Error::Image("BEV Format B item header truncated".into()));
            }
            let code = dec[pos];
            pos += 12;
            let raw = nul_slice(dec, pos, dec.len())?;
            if code != 0x01 && !raw.is_empty() {
                section.insert(num, codec::decode(raw));
                num += 1;
            }
            pos = (pos + raw.len() + 1).next_multiple_of(4);
        }
    }
    if pos + 4 != dec.len() || dec[pos..] != [0, 0, 0, 0] {
        return Err(Error::Image(format!(
            "BEV Format B file ended at {pos:#x} instead of {:#x}",
            dec.len().saturating_sub(4)
        )));
    }
    Ok(section)
}

/// Rebuild a `BEV.BIN` Format B file, replacing any strings present in `changes`.
fn rebuild_bev_story(dec: &[u8], changes: &BTreeMap<u32, String>, custom: &HashMap<char, Vec<u8>>) -> Result<Vec<u8>> {
    let nblocks = u32_at(dec, 0) as usize;
    let mut pos = 4usize;
    let mut out = Vec::with_capacity(dec.len() + 256);
    out.extend_from_slice(&dec[0..4]);
    let mut num = 0u32;
    for _ in 0..nblocks {
        let item_cnt = usize::from(u16_at(dec, pos + 2));
        let extra = usize::from(u16_at(dec, pos + 6));
        let hdr_end = (pos + 8 + extra * 4 + item_cnt).next_multiple_of(4);
        out.extend_from_slice(&dec[pos..hdr_end]);
        pos = hdr_end;
        for _ in 0..item_cnt {
            let code = dec[pos];
            out.extend_from_slice(&dec[pos..pos + 12]);
            pos += 12;
            let raw = nul_slice(dec, pos, dec.len())?;
            if code != 0x01 && !raw.is_empty() {
                if let Some(text) = changes.get(&num) {
                    let encoded = codec::encode(text, custom)?;
                    out.extend_from_slice(&encoded);
                    out.push(0);
                    let aligned = out.len().next_multiple_of(4);
                    out.resize(aligned, 0);
                } else {
                    let next_pos = (pos + raw.len() + 1).next_multiple_of(4);
                    out.extend_from_slice(&dec[pos..next_pos]);
                }
                num += 1;
            } else {
                let next_pos = (pos + raw.len() + 1).next_multiple_of(4);
                out.extend_from_slice(&dec[pos..next_pos]);
            }
            pos = (pos + raw.len() + 1).next_multiple_of(4);
        }
    }
    out.extend_from_slice(&dec[pos..]);
    Ok(out)
}

/// Extract raw string bytes from every section of the disc image.
fn extract_raw(disc: &Disc) -> Result<RawScript> {
    let mut raw_script = RawScript::new();

    let dat_raw = disc.read_from(DAT_PATH, 0)?;
    let dat = BinArchive::parse(&dat_raw)?;
    for &(name, idx, text_count) in PLAIN_DAT_TABLES {
        let dec = shade_lz::decompress(dat.entry(&dat_raw, idx)?)?;
        let count = u32_at(&dec, 0) as usize;
        let body_size = u32_at(&dec, 4) as usize;
        if text_count > count || body_size > dec.len() || 12 + count * 8 > body_size {
            return Err(Error::Image(format!("{name}: DAT string table header is out of bounds")));
        }
        let mut sec = BTreeMap::new();
        for i in 0..text_count {
            let off = u32_at(&dec, 12 + i * 8) as usize;
            sec.insert(i as u32, nul_slice(&dec, off, body_size)?.to_vec());
        }
        raw_script.insert(name.to_string(), sec);
    }
    for &(name, idx) in RELOC_DAT_TABLES {
        let dec = shade_lz::decompress(dat.entry(&dat_raw, idx)?)?;
        let count = u32_at(&dec, 0) as usize;
        let body_size = u32_at(&dec, 4) as usize;
        let rcnt = u32_at(&dec, body_size) as usize;
        let mut sec = BTreeMap::new();
        let mut num = 0u32;
        for i in 0..count {
            let off = u32_at(&dec, 12 + i * 8) as usize;
            if u32_at(&dec, 16 + i * 8) == 1 {
                sec.insert(num, nul_slice(&dec, off, body_size)?.to_vec());
                num += 1;
            }
        }
        for r in 0..rcnt {
            let slot = u32_at(&dec, body_size + 4 + r * 4) as usize;
            let target = u32_at(&dec, slot) as usize;
            sec.insert(num, nul_slice(&dec, target, body_size)?.to_vec());
            num += 1;
        }
        raw_script.insert(name.to_string(), sec);
    }
    for &(name, idx, stride) in SHIP_TABLES {
        let dec = shade_lz::decompress(dat.entry(&dat_raw, idx)?)?;
        if !dec.len().is_multiple_of(stride) {
            return Err(Error::Image(format!("{name}: size {} is not a multiple of {stride}", dec.len())));
        }
        let mut sec = BTreeMap::new();
        for i in 0..(dec.len() / stride) {
            let base = i * stride;
            sec.insert(i as u32, nul_slice(&dec, base + 1, base + 1 + SHIP_NAME_MAX + 1)?.to_vec());
        }
        raw_script.insert(name.to_string(), sec);
    }

    let bev_raw = disc.read_from(BEV_PATH, 0)?;
    let bev = BinArchive::parse(&bev_raw)?;
    for idx in BEV_STORY_START..=BEV_STORY_END {
        let dec = shade_lz::decompress(bev.entry(&bev_raw, idx)?)?;
        let nblocks = u32_at(&dec, 0) as usize;
        let mut pos = 4usize;
        let mut sec = BTreeMap::new();
        let mut num = 0u32;
        for _ in 0..nblocks {
            let item_cnt = usize::from(u16_at(&dec, pos + 2));
            let extra = usize::from(u16_at(&dec, pos + 6));
            pos = (pos + 8 + extra * 4 + item_cnt).next_multiple_of(4);
            for _ in 0..item_cnt {
                let code = dec[pos];
                pos += 12;
                let raw = nul_slice(&dec, pos, dec.len())?;
                if code != 0x01 && !raw.is_empty() {
                    sec.insert(num, raw.to_vec());
                    num += 1;
                }
                pos = (pos + raw.len() + 1).next_multiple_of(4);
            }
        }
        if !sec.is_empty() {
            raw_script.insert(format!("bev-{idx:03}"), sec);
        }
    }

    Ok(raw_script)
}

/// Extract all sections from the disc image.
fn extract_all(disc: &Disc) -> Result<Script> {
    let mut script = Script::new();

    // 1. DAT.BIN: plain tables, relocated tutorial tables, and ship blueprints.
    let dat_raw = disc.read_from(DAT_PATH, 0)?;
    let dat = BinArchive::parse(&dat_raw)?;
    for &(name, idx, text_count) in PLAIN_DAT_TABLES {
        let dec = shade_lz::decompress(dat.entry(&dat_raw, idx)?)?;
        script.insert(name.to_string(), extract_plain_dat(&dec, text_count)?);
    }
    for &(name, idx) in RELOC_DAT_TABLES {
        let dec = shade_lz::decompress(dat.entry(&dat_raw, idx)?)?;
        script.insert(name.to_string(), extract_reloc_dat(&dec)?);
    }
    for &(name, idx, stride) in SHIP_TABLES {
        let dec = shade_lz::decompress(dat.entry(&dat_raw, idx)?)?;
        script.insert(name.to_string(), extract_ships(&dec, stride)?);
    }

    // 2. BEV.BIN: Format B story, mission, briefing, and radio dialogue scripts.
    let bev_raw = disc.read_from(BEV_PATH, 0)?;
    let bev = BinArchive::parse(&bev_raw)?;
    for idx in BEV_STORY_START..=BEV_STORY_END {
        let dec = shade_lz::decompress(bev.entry(&bev_raw, idx)?)?;
        let section = extract_bev_story(&dec)?;
        if !section.is_empty() {
            script.insert(format!("bev-{idx:03}"), section);
        }
    }

    Ok(script)
}

pub struct Wg2pPsp;

pub static ADAPTER: Wg2pPsp = Wg2pPsp;

impl Adapter for Wg2pPsp {
    fn id(&self) -> &'static str {
        ID
    }

    fn name(&self) -> &'static str {
        NAME
    }

    fn platform(&self) -> &'static dyn Platform {
        &psp::PLATFORM
    }

    fn images(&self) -> &'static [Release] {
        // Redump's "Warship Gunner 2 Portable (Japan)", disc 88806.
        &[Release {
            sha1: ROM_SHA1,
            name: "Japan, version 1.01",
            size: ROM_SIZE,
            label: "ULJM-05553",
            version: "1.01",
            catalogue: Some(CatalogueEntry {
                catalogue: &psp::REDUMP,
                name: "Warship Gunner 2 Portable (Japan)",
                page: Some("http://redump.org/disc/88806/"),
            }),
        }]
    }

    fn source_language(&self) -> &'static str {
        SOURCE_LANGUAGE
    }

    fn kinds(&self) -> &'static [TextKind] {
        KINDS
    }

    fn fonts(&self) -> &'static [&'static str] {
        &["dejavu-condensed-bold", "unifont"]
    }

    fn extract(&self, image: &Image) -> Result<Pack> {
        let disc = image.disc()?;
        Ok(Pack::of(extract_all(disc)?))
    }

    fn verify(&self, image: &Image, texts: &Script) -> Result<()> {
        let disc = image.disc()?;
        let original = extract_raw(disc)?;
        let empty = HashMap::new();
        script::verify_by_place(texts, &original, |text| codec::encode(text, &empty))
    }

    fn write(&self, image: &Image, pack: &Pack, output: &Path, options: &BuildOptions) -> Result<Built> {
        let disc = image.disc()?;
        let original = extract_all(disc)?;

        // Reject unknown sections or string numbers before writing anything.
        for (section_name, pack_section) in &pack.texts {
            let Some(orig_section) = original.get(section_name) else {
                return text_error(format!("unknown section {section_name}"));
            };
            for &num in pack_section.keys() {
                if !orig_section.contains_key(&num) {
                    return text_error(format!("{section_name}.{num}: string does not exist"));
                }
            }
        }

        // Collect only the strings that actually differ from the game's own.
        let mut changed_by_section: BTreeMap<String, BTreeMap<u32, String>> = BTreeMap::new();
        let mut needed_chars = BTreeSet::new();
        let mut used_native_sjis = BTreeSet::new();
        for (section_name, orig_section) in &original {
            let pack_section = pack.texts.get(section_name);
            for (&num, orig_text) in orig_section {
                let effective = pack_section.and_then(|s| s.get(&num)).unwrap_or(orig_text);
                if effective != orig_text {
                    changed_by_section.entry(section_name.clone()).or_default().insert(num, effective.clone());
                }
                for ch in plain_characters(effective) {
                    if effective != orig_text {
                        needed_chars.insert(ch);
                    }
                    if let Some(code) = codec::native_sjis(ch) {
                        used_native_sjis.insert(code);
                    }
                }
            }
        }

        if changed_by_section.is_empty() {
            psp::write_image(disc, output, &[], &[])?;
            return Ok(Built { summary: vec!["no strings changed; rebuilt original image byte for byte".into()] });
        }

        // Allocate custom glyphs in CHR.BIN[1] only if the pack uses non-native characters.
        let game_font = load_font(disc)?;
        let font_sources =
            if options.fonts.is_empty() { crate::fonts::Font::built_ins(self.fonts()) } else { options.fonts.clone() };
        let (custom_enc, custom_glyphs) =
            font::allocate_custom_glyphs(&game_font, &font_sources, &needed_chars, &used_native_sjis)?;

        let mut replacements: Vec<(&str, Vec<u8>)> = Vec::new();
        let mut summary: Vec<String> = Vec::new();

        // 1. Rebuild DAT.BIN if any DAT section changed.
        let mut dat_changed: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
        let any_dat = PLAIN_DAT_TABLES.iter().any(|&(s, _, _)| changed_by_section.contains_key(s))
            || RELOC_DAT_TABLES.iter().any(|&(s, _)| changed_by_section.contains_key(s))
            || SHIP_TABLES.iter().any(|&(s, _, _)| changed_by_section.contains_key(s));
        if any_dat {
            let dat_raw = disc.read_from(DAT_PATH, 0)?;
            let dat = BinArchive::parse(&dat_raw)?;
            let mut dat_strings = 0usize;
            for &(name, idx, text_count) in PLAIN_DAT_TABLES {
                if let Some(changes) = changed_by_section.get(name) {
                    let dec = shade_lz::decompress(dat.entry(&dat_raw, idx)?)?;
                    let rebuilt = rebuild_plain_dat(&dec, text_count, changes, &custom_enc)?;
                    dat_changed.insert(idx, shade_lz::compress(&rebuilt));
                    dat_strings += changes.len();
                }
            }
            for &(name, idx) in RELOC_DAT_TABLES {
                if let Some(changes) = changed_by_section.get(name) {
                    let dec = shade_lz::decompress(dat.entry(&dat_raw, idx)?)?;
                    let rebuilt = rebuild_reloc_dat(&dec, changes, &custom_enc)?;
                    dat_changed.insert(idx, shade_lz::compress(&rebuilt));
                    dat_strings += changes.len();
                }
            }
            for &(name, idx, stride) in SHIP_TABLES {
                if let Some(changes) = changed_by_section.get(name) {
                    let dec = shade_lz::decompress(dat.entry(&dat_raw, idx)?)?;
                    let rebuilt = rebuild_ships(&dec, stride, name, changes, &custom_enc)?;
                    dat_changed.insert(idx, shade_lz::compress(&rebuilt));
                    dat_strings += changes.len();
                }
            }
            let new_dat = dat.repack(&dat_raw, &dat_changed)?;
            summary.push(format!(
                "DAT.BIN: {dat_strings} strings across {} tables ({} -> {} bytes)",
                dat_changed.len(),
                dat_raw.len(),
                new_dat.len()
            ));
            replacements.push((DAT_PATH, new_dat));
        }

        // 2. Rebuild BEV.BIN if any story section changed.
        let mut bev_changed: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
        let any_bev = changed_by_section.keys().any(|k| is_story_section(k));
        if any_bev {
            let bev_raw = disc.read_from(BEV_PATH, 0)?;
            let bev = BinArchive::parse(&bev_raw)?;
            let mut bev_strings = 0usize;
            for idx in BEV_STORY_START..=BEV_STORY_END {
                let sec_name = format!("bev-{idx:03}");
                if let Some(changes) = changed_by_section.get(&sec_name) {
                    let dec = shade_lz::decompress(bev.entry(&bev_raw, idx)?)?;
                    let rebuilt = rebuild_bev_story(&dec, changes, &custom_enc)?;
                    bev_changed.insert(idx, shade_lz::compress(&rebuilt));
                    bev_strings += changes.len();
                }
            }
            let new_bev = bev.repack(&bev_raw, &bev_changed)?;
            summary.push(format!(
                "BEV.BIN: {bev_strings} strings across {} scripts ({} -> {} bytes)",
                bev_changed.len(),
                bev_raw.len(),
                new_bev.len()
            ));
            replacements.push((BEV_PATH, new_bev));
        }

        // 3. Rebuild CHR.BIN if any custom glyphs were added to the font.
        if !custom_glyphs.is_empty() {
            let chr_raw = disc.read_from(CHR_PATH, 0)?;
            let chr = BinArchive::parse(&chr_raw)?;
            let new_font = game_font.rebuild(&custom_glyphs)?;
            let mut chr_changed = BTreeMap::new();
            chr_changed.insert(1, shade_lz::compress(&new_font));
            let new_chr = chr.repack(&chr_raw, &chr_changed)?;
            summary.push(format!(
                "CHR.BIN: added {} custom glyphs to font ({} -> {} bytes)",
                custom_glyphs.len(),
                chr_raw.len(),
                new_chr.len()
            ));
            replacements.push((CHR_PATH, new_chr));
        }

        // 4. Disable the MCB0.BLN/MCB1.BLN UMD stream cache so modified .BIN entries are always
        //    read directly from their archives instead of stale pre-baked cache bundles.
        let mcb0_size = disc.size(MCB0_PATH)? as usize;
        replacements.push((MCB0_PATH, vec![0u8; mcb0_size]));

        psp::write_image(disc, output, &[], &replacements)?;
        Ok(Built { summary })
    }

    fn glyph_size(&self) -> usize {
        font::GLYPH_HEIGHT
    }

    fn glyph_count(&self) -> usize {
        font::GLYPH_COUNT
    }

    fn glyph_shades(&self) -> &'static [u8] {
        &font::SHADES
    }

    fn glyph(&self, image: &Image, index: usize) -> Result<Vec<Vec<u8>>> {
        load_font(image.disc()?)?.glyph_rows(index)
    }

    fn code_at(&self, index: usize) -> u32 {
        font::code_at(index)
    }

    fn unmapped(&self, _text: &str) -> Vec<String> {
        Vec::new()
    }
}
