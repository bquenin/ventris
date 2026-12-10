//! `CHR.BIN[1]` font reader, glyph rasterizer, and custom character injector.
//!
//! `CHR.BIN` entry 1 decompresses to a table of `4,389` glyphs (`u32 count`, `count` `u32` byte
//! offsets, then individually ShadeEngine-compressed 300-byte bitmaps). Each glyph is 24×25 pixels
//! at 4 bits per pixel (12 bytes per row, low nibble = left pixel, high nibble = right pixel).
//!
//! Slot layout (from `0x08978910` and `0x089787e8` in `EBOOT.BIN`):
//! - `0..693`: JIS X 0208 non-kanji (`ku 1..=8`, `0x8140..=0x84BE`)
//! - `693..788`: native half-width ASCII (`0x20..=0x7E`, drawn in the left 12×25 half)
//! - `788`: single-byte half-width slot `0x7F` (free)
//! - `798..893`: `#h` serif ASCII bank (unused anywhere in the game; `821..=884` map directly to
//!   single-byte half-width codes `0xA0..=0xDF`, giving 64 + 1 = 65 free narrow slots!)
//! - `903..1007`: the 104 extra Shift-JIS kanji (`EXTRA_KANJI`)
//! - `1128..1222`: CP932 NEC specials (`ku 13`, `0x8740..=0x879C`)
//! - `1410..4389`: JIS X 0208 Level 1 kanji (`ku 16..=47`, `0x889F..=0x9872`)
//!
//! For any Latin / narrow character not in ASCII `0x20..=0x7E`, we rasterize it into the left
//! 12×25 half of a cell and place it in one of the 65 free half-width slots (`0xA0..=0xDF`, `0x7F`),
//! so Latin text is always narrow and even. For wide / non-Latin characters lacking a native JIS
//! glyph (e.g., Hangul or extra CJK), we place them in unused 2-byte JIS slots (`ku 9..=12`,
//! `14..=15`, then blank slots in `ku 1..=8`, then unused kanji slots).

use std::collections::{BTreeSet, HashMap};

use crate::codecs::shade_lz;
use crate::error::{Error, Result, text_error};
use crate::fonts::{self, Bitmap, Font};

use super::codec::{CP932_EXTRA, EXTRA_KANJI, decode_sjis, is_native_char};

pub const GLYPH_WIDTH: usize = 24;
pub const GLYPH_HEIGHT: usize = 25;
pub const GLYPH_BYTES: usize = (GLYPH_WIDTH / 2) * GLYPH_HEIGHT; // 300 bytes
pub const GLYPH_COUNT: usize = 4389;

const ASCII_BASE: usize = 693;
const EXTRA_KANJI_BASE: usize = 903;
/// Baseline row inside the 24×25 cell (native ASCII 'A' occupies rows 4..=20).
const BASELINE_Y: f64 = 20.5;
/// Nominal capital-letter ascent of the 16 px built-in fonts (`dejavu-condensed-bold`, `unifont`).
const NOMINAL_ASCENT: f64 = 13.0;
const TARGET_ASCENT: f64 = 15.5;

fn u32_at(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

/// Convert a JIS X 0208 / CP932 Shift-JIS 2-byte code to its `CHR.BIN[1]` glyph index
/// (exact mirror of `0x089787e8` in `EBOOT.BIN`).
#[cfg(test)]
pub fn sjis_to_glyph_index(code: u16) -> Option<usize> {
    let lead = (code >> 8) as u8;
    let trail = (code & 0xFF) as u8;
    let row_base = if (0x81..=0x9F).contains(&lead) {
        usize::from(lead - 0x81) * 2
    } else if (0xE0..=0xEF).contains(&lead) {
        usize::from(lead - 0xC1) * 2
    } else {
        return None;
    };
    let (ku_zero, ten_zero) = if (0x40..=0x7E).contains(&trail) {
        (row_base, usize::from(trail - 0x40))
    } else if (0x80..=0x9E).contains(&trail) {
        (row_base, usize::from(trail - 0x41))
    } else if (0x9F..=0xFC).contains(&trail) {
        (row_base + 1, usize::from(trail - 0x9F))
    } else {
        return None;
    };
    let idx = ku_zero * 94 + ten_zero;
    (idx < GLYPH_COUNT).then_some(idx)
}

/// Inverse of `sjis_to_glyph_index`: `(ku_zero * 94 + ten_zero)` -> Shift-JIS 2-byte code.
pub fn glyph_index_to_sjis(idx: usize) -> Option<u16> {
    if idx >= GLYPH_COUNT {
        return None;
    }
    let ku_zero = idx / 94;
    let ten_zero = idx % 94;
    let lead_step = ku_zero / 2;
    let lead = if lead_step < 31 { 0x81u8 + lead_step as u8 } else { 0xC1u8 + lead_step as u8 };
    let trail = if ku_zero.is_multiple_of(2) {
        if ten_zero < 63 { 0x40u8 + ten_zero as u8 } else { 0x41u8 + ten_zero as u8 }
    } else {
        0x9Fu8 + ten_zero as u8
    };
    Some(u16::from_be_bytes([lead, trail]))
}

/// 16-level 4-bit grayscale palette for `Adapter::glyph_shades`.
pub const SHADES: [u8; 16] = [0, 17, 34, 51, 68, 85, 102, 119, 136, 153, 170, 187, 204, 221, 238, 255];

/// Numeric code for `Adapter::code_at` (ASCII 0x20..=0x7E, 2-byte Shift-JIS, or glyph index).
pub fn code_at(index: usize) -> u32 {
    if (ASCII_BASE..ASCII_BASE + 95).contains(&index) {
        return (0x20 + (index - ASCII_BASE)) as u32;
    }
    if (EXTRA_KANJI_BASE..EXTRA_KANJI_BASE + EXTRA_KANJI.len()).contains(&index) {
        return u32::from(EXTRA_KANJI[index - EXTRA_KANJI_BASE].0);
    }
    if let Some(code) = glyph_index_to_sjis(index)
        && (decode_sjis((code >> 8) as u8, (code & 0xFF) as u8).is_some()
            || CP932_EXTRA.iter().any(|&(c, _)| c == code))
    {
        return u32::from(code);
    }
    index as u32
}

/// Parsed `CHR.BIN[1]` font table.
pub struct GameFont {
    pub raw: Vec<u8>,
    pub count: usize,
    pub offsets: Vec<usize>,
}

impl GameFont {
    pub fn parse(raw: Vec<u8>) -> Result<Self> {
        if raw.len() < 4 {
            return Err(Error::Image("CHR.BIN[1] font is too short".into()));
        }
        let count = u32_at(&raw, 0) as usize;
        if count != GLYPH_COUNT || 4 + count * 4 > raw.len() {
            return Err(Error::Image(format!("CHR.BIN[1] font header unexpected (count={count}, len={})", raw.len())));
        }
        let mut offsets = Vec::with_capacity(count);
        for i in 0..count {
            let off = u32_at(&raw, 4 + i * 4) as usize;
            if off >= raw.len() {
                return Err(Error::Image(format!("CHR.BIN[1] glyph {i} offset {off:#x} out of bounds")));
            }
            offsets.push(off);
        }
        Ok(Self { raw, count, offsets })
    }

    /// Decode one glyph as 25 rows of 25 4-bit shade indices (0..=15) for `Adapter::glyph`
    /// (the 24-pixel glyph sits in columns 0..24 with column 24 blank so the cell is square).
    pub fn glyph_rows(&self, index: usize) -> Result<Vec<Vec<u8>>> {
        let Some(&off) = self.offsets.get(index) else {
            return Err(Error::Image(format!("glyph index {index} out of range (0..{})", self.count)));
        };
        let dec = shade_lz::decompress(&self.raw[off..])?;
        let mut rows = Vec::with_capacity(GLYPH_HEIGHT);
        for y in 0..GLYPH_HEIGHT {
            let mut row = vec![0u8; GLYPH_HEIGHT];
            for x_pair in 0..(GLYPH_WIDTH / 2) {
                let b = dec.get(y * 12 + x_pair).copied().unwrap_or(0);
                row[x_pair * 2] = b & 0x0F;
                row[x_pair * 2 + 1] = b >> 4;
            }
            rows.push(row);
        }
        Ok(rows)
    }

    /// Rebuild `CHR.BIN[1]` with replaced glyph bitmaps (`glyph_index -> 300-byte 4bpp cell`).
    pub fn rebuild(&self, replacements: &HashMap<usize, Vec<u8>>) -> Result<Vec<u8>> {
        if replacements.is_empty() {
            return Ok(self.raw.clone());
        }
        let mut out = self.raw.clone();
        for (&idx, cell) in replacements {
            if idx >= self.count {
                return Err(Error::Image(format!("font glyph index {idx} out of range")));
            }
            let compressed = shade_lz::compress(cell);
            let new_off = out.len() as u32;
            out.extend_from_slice(&compressed);
            out[4 + idx * 4..8 + idx * 4].copy_from_slice(&new_off.to_le_bytes());
        }
        Ok(out)
    }
}

/// Whether `ch` should be drawn in a narrow half-width slot (Latin, Latin-Extended, punctuation).
fn is_narrow_script(ch: char) -> bool {
    let cp = ch as u32;
    // Latin-1 Supplement, Latin Extended-A/B/Additional, General Punctuation, Currency, Spacing Modifiers.
    (0x0080..=0x024F).contains(&cp)
        || (0x1E00..=0x1EFF).contains(&cp)
        || (0x2000..=0x206F).contains(&cp)
        || (0x20A0..=0x20CF).contains(&cp)
        || (0x02B0..=0x02FF).contains(&cp)
}

/// Render a `fonts::Bitmap` into a 24×25 4bpp glyph cell (300 bytes, low nibble = left pixel),
/// using bilinear area sampling for smooth antialiasing that matches the game's native font.
pub fn rasterize_bitmap(bm: &Bitmap, narrow: bool) -> Vec<u8> {
    let mut cell = vec![0u8; GLYPH_BYTES];
    let src_w = bm.width.max(1) as f64;
    let src_h = bm.rows.len() as f64;
    let src_ascent = bm.ascent.max(1) as f64;
    let src_descent = (src_h - src_ascent).max(0.0);

    // Target box inside the 24×25 cell:
    // - narrow (half-width): x in 1..12 (10.5 px wide) so letters have clean 1-px side bearings.
    // - wide (full-width):   x in 1..23 (22 px wide).
    // Use a uniform font-wide scale (TARGET_ASCENT / NOMINAL_ASCENT) so accented capitals ('É')
    // and lowercase letters ('é', 'ç', 'œ') share the exact cap-height and x-height of the game's
    // native ASCII bank, clamping only if a tall accent or deep descender would clip the cell.
    let (dst_x0, dst_w) = if narrow { (1.0, 10.5) } else { (1.0, 22.0) };
    let mut scale_y = TARGET_ASCENT / NOMINAL_ASCENT;
    if src_ascent * scale_y > BASELINE_Y - 0.5 {
        scale_y = (BASELINE_Y - 0.5) / src_ascent;
    }
    if src_descent * scale_y > (GLYPH_HEIGHT as f64 - BASELINE_Y) - 0.25 {
        scale_y = ((GLYPH_HEIGHT as f64 - BASELINE_Y) - 0.25) / src_descent;
    }
    let scale_x = (dst_w / src_w).min(scale_y);
    let rendered_w = src_w * scale_x;
    let x_offset = dst_x0 + (dst_w - rendered_w) * 0.5;
    let y_origin = BASELINE_Y - src_ascent * scale_y;

    let max_x = if narrow { 12 } else { GLYPH_WIDTH };
    // 4×4 supersampling per destination pixel for clean 4-bit antialiasing.
    for dy in 0..GLYPH_HEIGHT {
        for dx in 0..max_x {
            let mut hits = 0u32;
            for sy in 0..4 {
                let py = (dy as f64 + (sy as f64 + 0.5) / 4.0 - y_origin) / scale_y;
                let iy = py.floor() as i64;
                for sx in 0..4 {
                    let px = (dx as f64 + (sx as f64 + 0.5) / 4.0 - x_offset) / scale_x;
                    let ix = px.floor() as i64;
                    if bm.pixel(ix, iy) {
                        hits += 1;
                    }
                }
            }
            // Map 0..=16 hits to 0..=15 4-bit alpha.
            let val = ((hits * 15 + 8) / 16).min(15) as u8;
            let byte_idx = dy * 12 + dx / 2;
            if dx % 2 == 0 {
                cell[byte_idx] |= val;
            } else {
                cell[byte_idx] |= val << 4;
            }
        }
    }
    cell
}

/// Allocated custom glyph mappings: `(char -> encoded bytes, glyph_index -> 300-byte 4bpp cell)`.
pub type CustomGlyphs = (HashMap<char, Vec<u8>>, HashMap<usize, Vec<u8>>);

/// Allocate font slots and render 4bpp cells for all non-native characters used by a pack.
pub fn allocate_custom_glyphs(
    font: &GameFont,
    sources: &[Font],
    needed: &BTreeSet<char>,
    used_native_sjis: &BTreeSet<u16>,
) -> Result<CustomGlyphs> {
    let missing: Vec<char> = needed.iter().copied().filter(|&ch| !is_native_char(ch)).collect();
    if missing.is_empty() {
        return Ok((HashMap::new(), HashMap::new()));
    }
    if sources.is_empty() {
        return text_error(format!(
            "the translation uses characters the game's font lacks ({:?}) and no font was provided",
            &missing[..missing.len().min(8)]
        ));
    }

    let bitmaps = fonts::new_bitmaps(sources, &missing, false)?;

    // Narrow half-width single-byte slots: 0xA0..=0xDF (64 slots -> glyph 821..=884) + 0x7F (glyph 788).
    let mut free_narrow: Vec<(u8, usize)> =
        (0xA0u8..=0xDFu8).map(|b| (b, ASCII_BASE + usize::from(b - 0x20))).collect();
    free_narrow.push((0x7F, ASCII_BASE + usize::from(0x7Fu8 - 0x20)));

    // Wide 2-byte Shift-JIS slots: blank JIS slots in 1007..1410 (excluding row 13 CP932 specials),
    // then blank slots in 0..693, then unused Level-1 kanji in 1410..4389.
    let blank_off = font.offsets[0];
    let mut free_wide: Vec<(u16, usize)> = Vec::new();
    let mut push_wide = |idx: usize| {
        if let Some(code) = glyph_index_to_sjis(idx)
            && code <= 0x9872
            && !used_native_sjis.contains(&code)
            && !CP932_EXTRA.iter().any(|&(c, _)| c == code)
        {
            free_wide.push((code, idx));
        }
    };
    for (idx, &off) in font.offsets.iter().enumerate().take(1410).skip(1007) {
        if off == blank_off {
            push_wide(idx);
        }
    }
    for (idx, &off) in font.offsets.iter().enumerate().take(693).skip(1) {
        if off == blank_off {
            push_wide(idx);
        }
    }
    for idx in 1410..GLYPH_COUNT {
        push_wide(idx);
    }

    let mut narrow_chars = Vec::new();
    let mut wide_chars = Vec::new();
    for ch in missing {
        let bm = bitmaps
            .get(&ch)
            .ok_or_else(|| Error::Text(format!("no font provided a glyph for '{ch}' (U+{:04X})", ch as u32)))?;
        if is_narrow_script(ch) || bm.width <= 12 {
            narrow_chars.push((ch, bm));
        } else {
            wide_chars.push((ch, bm));
        }
    }

    if narrow_chars.len() > free_narrow.len() {
        return text_error(format!(
            "the translation needs {} extra narrow characters, and the game's font has room for at most {}",
            narrow_chars.len(),
            free_narrow.len()
        ));
    }
    if wide_chars.len() > free_wide.len() {
        return text_error(format!(
            "the translation needs {} extra wide characters, and the game's font has room for at most {}",
            wide_chars.len(),
            free_wide.len()
        ));
    }

    let mut encoding = HashMap::new();
    let mut glyphs = HashMap::new();
    for ((ch, bm), (byte, slot)) in narrow_chars.into_iter().zip(free_narrow) {
        encoding.insert(ch, vec![byte]);
        glyphs.insert(slot, rasterize_bitmap(bm, true));
    }
    for ((ch, bm), (code, slot)) in wide_chars.into_iter().zip(free_wide) {
        encoding.insert(ch, code.to_be_bytes().to_vec());
        glyphs.insert(slot, rasterize_bitmap(bm, false));
    }

    Ok((encoding, glyphs))
}
