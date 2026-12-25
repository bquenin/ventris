//! Narrow letters for Super Robot Wars Z, whose own drawing loop has only two-byte characters, each
//! as wide as the next.
//!
//! A letter a pack needs is one byte, and the code here, which a build adds to the program, teaches
//! the drawing loop and the routine that measures a string to read it: each letter moves the pen by
//! its own width. Every byte below 0x80 that is a letter's own ASCII code stands for itself, but the
//! ones the game gives another meaning:
//!
//! - 0x2E to 0x3D are the drawing loop's codes, so the digits, `.`, `/`, `:`, `;`, `<` and `=` are
//!   other bytes (`MOVED`);
//! - `$` starts a name the dialogue fills in, `%` a value the program's messages do, `\` a line
//!   break of the battle lines, and `<` and `[` the icons of the help: they are moved too, so that a
//!   letter is never taken for one.
//!
//! The other letters, those with accents or of another alphabet, share the 73 bytes that are left
//! (`FREE`). A saved game holds names of squads as bytes, so a letter must be the same byte in every
//! build: `ASSIGNED` has the byte of each letter of the languages written with these alphabets, no two
//! letters of one language with the same. Only characters outside one language's own take what byte is
//! free. A byte of a letter that a build does not have is drawn as the one nearest to it, or as a blank
//! (`NEAREST`): every letter cannot be there, as the texture below has 420 cells, and each of the game's
//! own characters on the screen takes one. None is the first byte of a two-byte character, so the parts of the game that step through a
//! string a character at a time step over them rightly.
//!
//! Three more bytes (`FIRST_POINTER` and up) stand for a whole text kept somewhere else: the byte and
//! the two after it are its number in a table of addresses, and the drawing loop goes on there and
//! comes back at its end. Text the game holds in a field of a fixed size, or copies into one, is
//! put there when it is longer than the field. Two others (`FIRST_SHORT_POINTER`) do the same with
//! one byte after them, for the fields of a single two-byte character.
//!
//! The letters' glyphs are drawn at the size of the game's own, 24 by 24 pixels, into the texture
//! the game builds its glyphs in. It keeps some glyphs there for good (the digits and the space),
//! and the letters are added after them when it starts.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::{Result, text_error};
use crate::fonts::{self, Bitmap, Font};
use crate::platforms::asm_mips::{Assembly, assemble};

use super::{GLYPH_BYTES, GLYPH_SIZE};

/// ASCII characters whose own byte means something else to the game, and the byte each is.
const MOVED: [(char, u8); 20] = [
    ('0', 0x01),
    ('1', 0x02),
    ('2', 0x03),
    ('3', 0x04),
    ('4', 0x05),
    ('5', 0x06),
    ('6', 0x07),
    ('7', 0x08),
    ('8', 0x09),
    ('9', 0x0B),
    ('.', 0x0C),
    ('/', 0x0D),
    (':', 0x0E),
    (';', 0x0F),
    ('<', 0x10),
    ('=', 0x11),
    ('$', 0x12),
    ('%', 0x13),
    ('[', 0x14),
    ('\\', 0x15),
];
/// The bytes for the letters that are not ASCII, in the order they are handed out.
const FREE: [std::ops::RangeInclusive<u8>; 4] = [0x16..=0x1A, 0x7F..=0x80, 0xA0..=0xDF, 0xFD..=0xFE];
/// The characters each of them is, one for each language that has a letter there: none of the letters and
/// punctuation of a language share a byte. A name in a saved game is read by this table, so a character
/// here never changes its byte; one may be added to a byte.
const ASSIGNED: [(u8, &str); 73] = [
    (0x16, "ўџґ–"),
    (0x17, "ÒĄĝīŘşŰŷφЦ"),
    (0x18, "ÜŜťŪżȘπёќҐ"),
    (0x19, "λЎЩ’"),
    (0x1A, "ÔĜŅŞŻΦМ"),
    (0x7F, "ÓĦıĻŢΊД"),
    (0x80, "ªûĂĠłžωр"),
    (0xA0, "«"),
    (0xA1, "øğŁŽΈЁїћ"),
    (0xA2, "ÂāąŤρл"),
    (0xA3, "ÁĀăŃςс"),
    (0xA4, "ÃĽńσт"),
    (0xA5, "Àšτу"),
    (0xA6, "ÆĘņŔΆф"),
    (0xA7, "ÅĆěυх"),
    (0xA8, "ÇćĈďψц"),
    (0xA9, "ÄĉΉч"),
    (0xAA, "ÊĊŇϊъіњ"),
    (0xAB, "ÉċχЄЈы"),
    (0xAC, "Ëňόьј"),
    (0xAD, "ÈČϋэєѕ"),
    (0xAE, "Îčώюѓ"),
    (0xAF, "ÍƏύЋя"),
    (0xB0, "ÏĎĐŐΌА"),
    (0xB1, "ÌđőΎБ"),
    (0xB2, "ĒŒΏВ"),
    (0xB3, "ēœΐГ"),
    (0xB4, "Αђ—"),
    (0xB5, "ÕŕΒЕ"),
    (0xB6, "ÑĖΓЖ"),
    (0xB7, "ÖėΔЗ"),
    (0xB8, "ÐΕИ‘"),
    (0xB9, "ÙęřșəΖЅЙ"),
    (0xBA, "ØĚŚȚΗК"),
    (0xBB, "ÚśțΘЛ"),
    (0xBC, "Ι“"),
    (0xBD, "ÛŝΚН"),
    (0xBE, "ÞĞΛ„"),
    (0xBF, "Μш”"),
    (0xC0, "àŠΝО"),
    (0xC1, "¡ÝġΞП"),
    (0xC2, "âĢΟР"),
    (0xC3, "ßģţΠС"),
    (0xC4, "äĤΡТ"),
    (0xC5, "áĥΣУ"),
    (0xC6, "Ѓ…"),
    (0xC7, "ãħΤФ"),
    (0xC8, "åΥХ"),
    (0xC9, "æΧЧ"),
    (0xCA, "çĪΨШ"),
    (0xCB, "ëūΩЊщ"),
    (0xCC, "èŬΪІЉЪ"),
    (0xCD, "éŭΫЇЫљ"),
    (0xCE, "êĮŮάЌЬ"),
    (0xCF, "ìįůέЂЭ"),
    (0xD0, "íİήЏЮ"),
    (0xD1, "îűίЯ"),
    (0xD2, "ïŲΰа"),
    (0xD3, "ðųαб"),
    (0xD4, "ñĴŴβв"),
    (0xD5, "òĵŵγг"),
    (0xD6, "óĶŶδд"),
    (0xD7, "·ôķεе"),
    (0xD8, "Ÿζж"),
    (0xD9, "õĹŹηз"),
    (0xDA, "ºöĺźθи"),
    (0xDB, "»"),
    (0xDC, "ùļιй"),
    (0xDD, "úκк"),
    (0xDE, "üľμм"),
    (0xDF, "¿ýνн"),
    (0xFD, "þξо"),
    (0xFE, "ÿοп"),
];
/// The letter or mark of ASCII that is drawn for each of these in a build that does not have it.
const NEAREST: [(char, &str); 25] = [
    ('A', "ÀÁÂÃÄÅÆ"),
    ('C', "Ç"),
    ('D', "Ð"),
    ('E', "ÈÉÊË"),
    ('I', "ÌÍÎÏ"),
    ('N', "Ñ"),
    ('O', "ÒÓÔÕÖØŒ"),
    ('U', "ÙÚÛÜ"),
    ('Y', "ÝŸ"),
    ('a', "ªàáâãäåæ"),
    ('c', "ç"),
    ('d', "ð"),
    ('e', "èéêë"),
    ('i', "ìíîï"),
    ('n', "ñ"),
    ('o', "ºòóôõöøœ"),
    ('s', "ß"),
    ('u', "ùúûü"),
    ('y', "ýÿ"),
    ('-', "–—"),
    ('\'', "‘’"),
    ('"', "“”„«»"),
    ('.', "·…"),
    ('!', "¡"),
    ('?', "¿"),
];
/// A short piece of the line the game draws under a glossary link, and how far it moves the pen.
const UNDERLINE: u8 = 0xFF;
const UNDERLINE_ADVANCE: u8 = 3;
/// A text kept elsewhere: one of two bytes and one more, or one of three and two more.
const FIRST_SHORT_POINTER: u8 = 0x1B;
const FIRST_POINTER: u8 = 0x1D;
/// What follows a pointer is six bits a byte, from this value up.
const POINTER_DIGIT: u8 = 0xA0;
/// How many texts each kind of pointer can number.
pub const SHORT_POINTERS: usize = 2 * 64;
pub const LONG_POINTERS: usize = 3 * 64 * 64;

/// How far the pen moves for a space, and the room left beside a letter's ink, in pixels of a cell.
const SPACE: u8 = 6;
const LEFT: f64 = 1.0;
const BESIDE: f64 = 2.0;
/// The row of a cell that letters stand on.
const BASELINE: f64 = 19.0;
/// How much of a cell several letters drawn in one take, and how narrow they may be made for that.
const CELL_INK: f64 = 22.0;
const NARROWEST: f64 = 0.6;
/// Each pixel of a cell is looked at in this many places across and down.
const SAMPLES: usize = 8;

/// The full-width letters, which a player's own names are written with.
const WIDE_CAPITALS: u8 = 0x60;
const WIDE_SMALL: u8 = 0x81;
const WIDE_LETTERS: usize = 0x3B;

/// Whether a character that the game's font has as well is drawn narrow in Latin, Greek or Cyrillic
/// text: letters of those alphabets and the punctuation used with them.
fn is_narrow(char: char) -> bool {
    matches!(char, ' '..='~' | '\u{A0}'..='\u{52F}' | '\u{1E00}'..='\u{1FFF}' | '\u{2010}'..='\u{203A}' | '\u{20AC}')
}

/// Whether the text is in Chinese, Japanese or Korean, whose punctuation is the game's own.
fn is_east_asian(char: char) -> bool {
    matches!(char, '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{9FFF}' | '\u{AC00}'..='\u{D7A3}')
}

/// The characters of a text that are drawn as narrow letters, given whether the game's font has a
/// character: what it lacks, and Latin, Greek and Cyrillic letters with their punctuation unless
/// the text is in an East Asian language.
pub fn narrow_in(text: &str, in_font: &dyn Fn(char) -> bool) -> impl Fn(char) -> bool + use<> {
    let east_asian = text.chars().any(is_east_asian);
    let lacking: BTreeSet<char> = text.chars().filter(|char| !in_font(*char)).collect();
    move |char| char.is_ascii() || lacking.contains(&char) || (is_narrow(char) && !east_asian)
}

/// The byte each of the characters of `used` that are not ASCII is, by `ASSIGNED`. One that is not there,
/// or whose byte another of the pack's has, takes the first that is left, or none.
pub fn assigned(used: &BTreeSet<char>) -> BTreeMap<char, Option<u8>> {
    let mut found: BTreeMap<char, Option<u8>> = BTreeMap::new();
    let mut free: BTreeSet<u8> = FREE.into_iter().flatten().collect();
    for (byte, chars) in ASSIGNED {
        if let Some(char) = chars.chars().find(|char| used.contains(char)) {
            found.insert(char, Some(byte));
            free.remove(&byte);
        }
    }
    for char in used.iter().filter(|char| !char.is_ascii()) {
        found.entry(*char).or_insert_with(|| free.pop_first());
    }
    found
}

/// Every byte that is a letter in some build, and the character of ASCII nearest to it. A byte that several
/// alphabets share is taken for the letter of a western language, as most packs are in one.
fn letter_bytes() -> impl Iterator<Item = (u8, Option<char>)> {
    let own = (' '..='~').filter(|char| MOVED.iter().all(|(moved, _)| moved != char));
    let ascii = own.map(|char| (char as u8, Some(char))).chain(MOVED.map(|(char, byte)| (byte, Some(char))));
    let nearest = |char: char| NEAREST.iter().find(|(_, chars)| chars.contains(char)).map(|(near, _)| *near);
    ascii.chain(ASSIGNED.map(|(byte, chars)| (byte, chars.chars().find_map(nearest))))
}

/// The letters a build draws: the byte each is, how far each moves the pen, and its glyph.
pub struct Letters {
    bytes: BTreeMap<char, u8>,
    /// How far the pen moves, by byte, in pixels of a cell 24 wide.
    advances: [u8; 256],
    /// The bytes that have a glyph, in the order of `glyphs`.
    drawn: Vec<u8>,
    glyphs: Vec<[u8; GLYPH_BYTES]>,
}

impl Letters {
    /// The letters for the characters a pack uses, drawn from `sources`, and a piece of `line`, the
    /// game's own glyph for an underline.
    pub fn new(used: &BTreeSet<char>, sources: &[Font], line: &[u8]) -> Result<Letters> {
        let assigned = assigned(used);
        let mut bytes = BTreeMap::new();
        let others = used.iter().filter(|char| !char.is_ascii()).count();
        for char in used {
            let byte = match MOVED.iter().find(|(moved, _)| moved == char) {
                Some((_, byte)) => *byte,
                None if char.is_ascii_control() => {
                    return text_error(format!("the pack uses a control character, U+{:04X}", *char as u32));
                }
                None if char.is_ascii() => *char as u8,
                None => match assigned[char] {
                    Some(byte) => byte,
                    None => {
                        return text_error(format!(
                            "the pack uses {others} different characters that are neither ASCII nor in the game's \
                             font, and there is room for {}",
                            FREE.into_iter().flatten().count()
                        ));
                    }
                },
            };
            bytes.insert(*char, byte);
        }
        let mut letters = Letters { bytes, advances: [0; 256], drawn: Vec::new(), glyphs: Vec::new() };
        // A space, and the space that does not break a line, have no ink; fonts need not have them.
        let inked: Vec<char> = used.iter().copied().filter(|char| !char.is_whitespace()).collect();
        let bitmaps = fonts::new_bitmaps(sources, &inked, false)?;
        for (char, byte) in &letters.bytes {
            let Some(bitmap) = bitmaps.get(char) else {
                letters.advances[usize::from(*byte)] = SPACE;
                continue;
            };
            let (glyph, advance) = drawn(bitmap);
            letters.advances[usize::from(*byte)] = advance;
            letters.drawn.push(*byte);
            letters.glyphs.push(glyph);
        }
        let mut piece = [0; GLYPH_BYTES];
        let rows = piece.as_chunks_mut::<{ GLYPH_SIZE / 2 }>().0.iter_mut();
        for (row, own) in rows.zip(line.as_chunks::<{ GLYPH_SIZE / 2 }>().0) {
            row[..2].fill(own[GLYPH_SIZE / 4]);
        }
        letters.advances[usize::from(UNDERLINE)] = UNDERLINE_ADVANCE;
        letters.drawn.push(UNDERLINE);
        letters.glyphs.push(piece);
        Ok(letters)
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// How many letters have a glyph.
    pub fn glyph_count(&self) -> usize {
        self.glyphs.len() - 1
    }

    /// The byte that is a character here, if it is one of the letters.
    pub fn byte(&self, char: char) -> Option<u8> {
        self.bytes.get(&char).copied()
    }

    /// A glyph as wide as the game's own with `text` in its middle, its letters made narrower when they
    /// would not fit, unless they would be too narrow to read.
    pub fn cell(&self, text: &str) -> Option<[u8; GLYPH_BYTES]> {
        let bytes: Vec<usize> = text.chars().map(|char| self.byte(char).map(usize::from)).collect::<Option<_>>()?;
        let wide = bytes.iter().map(|byte| usize::from(self.advances[*byte])).sum::<usize>().max(1);
        // Every letter side by side, a level for each pixel.
        let mut line = vec![0.0; GLYPH_SIZE * wide];
        let mut pen = 0;
        for byte in bytes {
            if let Some(glyph) = self.drawn.iter().position(|drawn| usize::from(*drawn) == byte) {
                for at in 0..GLYPH_SIZE * GLYPH_SIZE {
                    let (row, column) = (at / GLYPH_SIZE, pen + at % GLYPH_SIZE);
                    if column < wide {
                        line[row * wide + column] += f64::from(self.glyphs[glyph][at / 2] >> (4 * (at % 2)) & 0xF);
                    }
                }
            }
            pen += usize::from(self.advances[byte]);
        }
        let scale = (CELL_INK / wide as f64).min(1.0);
        if scale < NARROWEST {
            return None;
        }
        let left = (GLYPH_SIZE as f64 - wide as f64 * scale) / 2.0;
        let mut cell = [0; GLYPH_BYTES];
        for at in 0..GLYPH_SIZE * GLYPH_SIZE {
            // The part of the line that this pixel covers.
            let (from, to) = ((at % GLYPH_SIZE) as f64 - left, (at % GLYPH_SIZE) as f64 + 1.0 - left);
            let (from, to) = (from / scale, to / scale);
            let covered = |column: usize| (to.min(column as f64 + 1.0) - from.max(column as f64)).max(0.0);
            let ink: f64 = (0..wide).map(|column| line[at / GLYPH_SIZE * wide + column] * covered(column)).sum();
            let level = (ink * scale).round().min(15.0) as u8;
            cell[at / 2] |= level << (4 * (at % 2));
        }
        Some(cell)
    }

    /// How far a letter moves the pen where the game draws a character `width` pixels wide.
    pub fn advance(&self, char: char, width: usize) -> usize {
        self.byte(char).map_or(0, |byte| scaled(self.advances[usize::from(byte)], width))
    }
}

/// A letter's advance at the size of the text, as the code below works it out.
fn scaled(advance: u8, width: usize) -> usize {
    (usize::from(advance) * width + GLYPH_SIZE / 2) / GLYPH_SIZE
}

/// A glyph of a font as the game stores one, with its ink moved to the left of the cell, and how far
/// it moves the pen.
///
/// Whatever the size it was drawn at, it is brought to the 24 rows of a cell, and each pixel's level
/// is the share of it that is ink, as the smooth edges of the game's own glyphs are.
fn drawn(bitmap: &Bitmap) -> ([u8; GLYPH_BYTES], u8) {
    let mut glyph = [0; GLYPH_BYTES];
    let scale = bitmap.rows.len() as f64 / GLYPH_SIZE as f64;
    let inked = |x: usize| (0..bitmap.rows.len()).any(|y| bitmap.pixel(x as i64, y as i64));
    let (Some(first), Some(last)) = ((0..bitmap.width).find(|x| inked(*x)), (0..bitmap.width).rfind(|x| inked(*x)))
    else {
        return (glyph, SPACE);
    };
    let above = bitmap.ascent as f64 / scale;
    for y in 0..GLYPH_SIZE {
        for x in 0..GLYPH_SIZE {
            let place = |cell: usize, sample: usize| cell as f64 + (sample as f64 + 0.5) / SAMPLES as f64;
            let ink = (0..SAMPLES * SAMPLES)
                .filter(|sample| {
                    let from_left = (place(x, sample % SAMPLES) - LEFT) * scale + first as f64;
                    let from_top = (place(y, sample / SAMPLES) - BASELINE + above) * scale;
                    bitmap.pixel(from_left.floor() as i64, from_top.floor() as i64)
                })
                .count();
            let level = ((ink * 15 + SAMPLES * SAMPLES / 2) / (SAMPLES * SAMPLES)) as u8;
            glyph[y * GLYPH_SIZE / 2 + x / 2] |= if x % 2 == 0 { level } else { level << 4 };
        }
    }
    let wide = (last + 1 - first) as f64 / scale;
    (glyph, (wide + BESIDE).round().min(GLYPH_SIZE as f64) as u8)
}

/// The bytes that stand for text number `index` of those kept elsewhere.
pub fn pointer(index: usize) -> [u8; 3] {
    let digit = |place: usize| POINTER_DIGIT + (index >> (6 * place) & 0x3F) as u8;
    [FIRST_POINTER + (index >> 12) as u8, digit(1), digit(0)]
}

/// The same for the first `SHORT_POINTERS` of them, in two bytes.
pub fn short_pointer(index: usize) -> [u8; 2] {
    [FIRST_SHORT_POINTER + (index >> 6) as u8, POINTER_DIGIT + (index & 0x3F) as u8]
}

/// The largest text a battle line may be, with the zero byte that ends it: the size of the buffer
/// the game's is replaced with.
pub const BATTLE_BUFFER: usize = 256;

/// What the added code finds its data by. Each table is at a fixed place from the start.
const TABLES: usize = 0x200;
const CODE: usize = 0x900;
const CODE_END: usize = 0x1200;

/// What is added to the program's memory, from an address on: the tables, the code, the buffer, the
/// glyphs and the texts kept elsewhere.
pub struct Added {
    pub data: Vec<u8>,
    /// What is changed in the program itself: an address, and the bytes that go there.
    pub patches: Vec<(u32, Vec<u8>)>,
}

/// Build what is added at `base`: the letters, and `texts`, each ending without its zero byte, by
/// the number `pointer` gives. `quotes` are the characters that open what someone says.
pub fn added(letters: &Letters, texts: &[Vec<u8>], quotes: &[char], base: u32) -> Result<Added> {
    let mut data = vec![0; CODE_END];
    // The tables, by byte: the glyph a byte is (0 for none), counting from 1; and by glyph, its
    // advance. The last glyph is the one with no ink, for the spaces.
    let blank = letters.drawn.len() + 1;
    data[0x100 + blank] = SPACE;
    for byte in letters.bytes.values().chain([&UNDERLINE]) {
        let glyph = letters.drawn.iter().position(|drawn| drawn == byte).map_or(blank, |at| at + 1);
        data[usize::from(*byte)] = glyph as u8;
        data[0x100 + glyph] = letters.advances[usize::from(*byte)];
    }
    // A saved game made with another build may hold a letter this one does not have. It is drawn as the one
    // nearest to it, or as a blank: a byte that is no letter would take the one after it with it.
    let had: BTreeSet<u8> = letters.bytes.values().copied().collect();
    for (byte, nearest) in letter_bytes().filter(|(byte, _)| !had.contains(byte)) {
        let glyph = nearest.and_then(|char| letters.byte(char)).map_or(blank as u8, |near| data[usize::from(near)]);
        data[usize::from(byte)] = glyph;
    }
    for quote in quotes.iter().filter_map(|quote| letters.byte(*quote)) {
        data[TABLES + usize::from(quote)] = 1;
    }
    for at in 0..WIDE_LETTERS {
        let trail = WIDE_CAPITALS + at as u8;
        let char = match trail {
            WIDE_CAPITALS..=0x79 => b'A' + (trail - WIDE_CAPITALS),
            WIDE_SMALL.. => b'a' + (trail - WIDE_SMALL),
            _ => continue,
        };
        if let Some(byte) = letters.byte(char::from(char)) {
            data[TABLES + 0x100 + at] = data[usize::from(byte)];
        }
    }
    let battle = data.len();
    data.resize(battle + BATTLE_BUFFER, 0);
    let glyphs = data.len();
    letters.glyphs.iter().for_each(|glyph| data.extend_from_slice(glyph));
    let table = data.len();
    data.resize(table + 4 * texts.len(), 0);
    for (index, text) in texts.iter().enumerate() {
        let address = base + data.len() as u32;
        data[table + 4 * index..][..4].copy_from_slice(&address.to_le_bytes());
        data.extend_from_slice(text);
        data.push(0);
    }
    let at = |offset: usize| i64::from(base) + offset as i64;
    let symbols = [
        ("letters", at(0)),
        ("advances", at(0x100)),
        ("quotes", at(TABLES)),
        ("wide_letters", at(TABLES + 0x100)),
        ("cells", at(TABLES + 0x200)),
        ("added_code", at(CODE)),
        ("battle_buffer", at(battle)),
        ("glyphs", at(glyphs)),
        ("glyph_count", letters.glyphs.len() as i64),
        ("texts", at(table)),
    ];
    let Assembly { segments, .. } = assemble(SOURCE, &symbols)?;
    let mut patches = Vec::new();
    for (address, bytes) in segments {
        if address == base + CODE as u32 {
            if CODE + bytes.len() > CODE_END {
                return text_error("the code for the narrow letters is larger than its place");
            }
            data[CODE..CODE + bytes.len()].copy_from_slice(&bytes);
        } else {
            patches.push((address, bytes));
        }
    }
    Ok(Added { data, patches })
}

/// The code. The registers t0 to t9 are free in the drawing loop, as nothing it holds in them
/// outlives a character.
const SOURCE: &str = "
style = $46E330             ; the fields of the text's style, and the glyph texture's
style_width = 20            ; of a character, then its height
style_advance = 24          ; of the pen, then of the line
two_sizes = 72              ; set where text has a size for each of two sets of characters
first_width = 56
first_advance = 60
second_advance = 68
next_x = 8                  ; the next free cell of the texture, for this frame
next_y = 10
kept_x = 12                 ; and the first one after the glyphs kept for good
kept_y = 14
texture = 128
dialogue_style = $41E730    ; the size of the dialogue's characters, at 16 and 17

; In the scratchpad, which `at` points at throughout the drawing loop.
pen = 48
size = 60
step = 56
finished = 72
come_back = 108             ; where a text kept elsewhere was called from, or zero

; ---- the drawing loop

org $13A38C                 ; before the first character: it was a nop
    sw    zero, come_back(at)

org $13A3F8                 ; a zero byte, and no name to come back from
    j     text_ended
    lui   at, $7000

org $13A5F8                 ; a byte that is not one of the loop's codes; it loads v1 for the loop
    j     draw

org $13AB28                 ; how many characters the list it fills may hold: it was 319
    addiu v0, zero, 999
org $13A094                 ; and that list's size
    addiu a1, zero, 32000

org $13A234                 ; the glyphs kept for good have been drawn
    jal   keep_letters

; ---- the width of a string

org $139B00
    j     measure
    nop

; ---- the dialogue

org $220EE0                 ; whether the second line opens what the first names the speaker of
    j     speaker_line
    addu  a0, s0, a1

org $221630                 ; a line with a glossary link is drawn in pieces: where the next starts
    jal   width_of
org $221638
    nop
    nop
    move  v1, v0

org $2215F4                 ; the line under a link, one character of it for each of the link's
    jal   underline
org $221618                 ; and its end, which is written with the line
    nop

org $22049C                 ; how wide a link is, for the frame around it
    jal   half_width_of
org $21A1EC                 ; which was its characters times the size of one, in a0
    jal   frame_width
    nop

org $219268                 ; the same frame while the glossary is open, which was placed by counting
    jal   $220C20           ; characters: it is taken from what the line kept of its links instead
    nop
    lbu   a1, 4(s3)
    jal   $220850
    move  a0, v0
    beqz  v0, $2192E0
    nop
    jal   frame_of
    nop
    b     $2192E0
    nop

org $1D7A54                 ; the log of what was said: where a line's speaker ends
    jal   find_quote
org $1D7A70
    jal   find_quote

; ---- text set by how many bytes it has

org $2123D4
    jal   wide_length
org $2123E0
    jal   wide_length
org $250A24
    jal   wide_length
org $250A88
    jal   wide_length
org $250B00
    jal   wide_length

; ---- the battle lines, which were put together in 96 bytes

org $2EA290
    lui   s2, %hi(battle_buffer)
org $2EA29C
    addiu s2, s2, %lo(battle_buffer)
org $2EBD68
    jal   print_battle_line
org $2EBE00
    jal   clear_battle_line

; ---- what looks for the ends of lines, or for icons, in a text: one kept elsewhere is looked up first

org $33E2A0                 ; the help with icons among its words, when it is measured
    jal   measured_help
org $33E4AC                 ; and when it is drawn
    jal   drawn_help
org $3A96EC                 ; a line of a description, by its number
    jal   line_of_text
org $261B30                 ; a description, as its lines
    j     split_text
    nop

; ---- the help with icons among its words

org $33E360                 ; its lines are copied to be measured, which was two bytes at a time: the
    addu  a0, s0, s2        ; second goes along only if the first starts a two-byte character
    sb    v1, 0(a0)
    lw    t0, 4236(sp)
    xori  t1, v1, $20       ; $81 to $9F and $E0 to $FC, which v1 has with their sign
    addiu t1, t1, $5F
    sltiu t1, t1, $3C
    addiu t1, t1, 1
    lb    v0, 1(t0)
    addu  s2, s2, t1
    sb    v0, 1(a0)
    addu  t0, t0, t1
    sw    t0, 4236(sp)

org $33E740                 ; and to be drawn
    addu  v1, s3, sp
    sb    a0, 192(v1)
    lw    t0, 460(sp)
    xori  t1, a0, $20
    addiu t1, t1, $5F
    sltiu t1, t1, $3C
    addiu t1, t1, 1
    lb    v0, 1(t0)
    addu  s3, s3, t1
    sb    v0, 193(v1)
    addu  t0, t0, t1
    b     $33E790
    sw    t0, 460(sp)

org added_code

; v0 is the byte, s4 points at the one after it, s0 at the record of the character to draw.
draw:
    lui   t0, %hi(letters)
    addu  t0, t0, v0
    lbu   t1, %lo(letters)(t0)
    lbu   a0, 0(s4)
    bnez  t1, .letter
    addiu t2, v0, -$1B
    sltiu t2, t2, 5
    bnez  t2, .elsewhere
    addiu t2, zero, $82
    bne   v0, t2, .wide
    addiu t2, a0, -$60
    sltiu t3, t2, $3B
    beqz  t3, .wide
    lui   t0, %hi(wide_letters)
    addu  t0, t0, t2
    lbu   t1, %lo(wide_letters)(t0)
    lui   t0, %hi(cells)
    beqz  t1, .wide
    sll   t2, t1, 2
    addu  t0, t0, t2
    lw    t2, %lo(cells)(t0)
    nop
    beqz  t2, .wide         ; the game is drawing the glyphs it keeps, each in a place of its own
    nop
    b     .letter
    addiu s4, s4, 1

.wide:                      ; one of the game's own characters
    j     $13A600
    nop

.elsewhere:
    addiu t9, ra, 0
    jal   text_elsewhere
    addiu t8, s4, 0
    addiu ra, t9, 0
    sw    t8, come_back(at)
    j     $13A390
    addiu s4, t0, 0

.letter:
    lh    t2, two_sizes(s1)
    lw    v1, 52(at)
    beqz  t2, .sized
    lw    t4, style_advance(s1)
    lw    v1, first_width(s1)
    lw    t4, first_advance(s1)
.sized:
    lui   t0, %hi(advances)
    addu  t0, t0, t1
    lbu   t3, %lo(advances)(t0)
    andi  t5, v1, $FFFF
    mult  t5, t3
    mflo  t5
    addiu t5, t5, 12
    addiu t6, zero, 24
    divu  t5, t6
    mflo  t5
    sw    v1, size(at)
    sw    t4, step(at)
    lui   t0, %hi(cells)
    sll   t1, t1, 2
    addu  t0, t0, t1
    lw    t2, %lo(cells)(t0)
    sh    t5, step(at)
    beqz  t2, .blank
    srl   t3, t2, 16
    andi  t3, t3, $FF
    sh    t2, 0(s0)
    sh    t3, 2(s0)
    srl   t3, t2, 24
    j     $13AB20
    sb    t3, 17(s0)
.blank:
    lhu   t3, pen(at)
    nop
    addu  t3, t3, t5
    j     $13A390
    sh    t3, pen(at)

; The text that v0 and what t8 points at stand for: its address in t0, and t8 after them.
text_elsewhere:
    lbu   t0, 0(t8)
    addiu t1, v0, -$1D
    addiu t0, t0, -$A0
    bgez  t1, .long
    addiu t8, t8, 1
    addiu t1, v0, -$1B
    sll   t1, t1, 6
    b     .found
    addu  t0, t0, t1
.long:
    lbu   t2, 0(t8)
    addiu t8, t8, 1
    sll   t1, t1, 6
    addu  t0, t0, t1
    sll   t0, t0, 6
    addu  t0, t0, t2
    addiu t0, t0, -$A0
.found:
    sll   t0, t0, 2
    lui   t1, %hi(texts)
    addu  t1, t1, t0
    lw    t0, %lo(texts)(t1)
    jr    ra
    nop

; The text at a0, or the one kept elsewhere that it stands for.
whole_text:
    lbu   v0, 0(a0)
    nop
    addiu t0, v0, -$1B
    sltiu t0, t0, 5
    beqz  t0, .same
    addiu t8, a0, 1
    addiu t7, ra, 0
    jal   text_elsewhere
    nop
    addiu ra, t7, 0
    addiu a0, t0, 0
.same:
    jr    ra
    nop

measured_help:
    addiu t9, ra, 0
    jal   whole_text
    nop
    addiu ra, t9, 0
    jr    ra
    sw    a0, 4236(sp)

drawn_help:
    addiu t9, ra, 0
    jal   whole_text
    nop
    addiu ra, t9, 0
    jr    ra
    sw    a0, 460(sp)

line_of_text:
    addiu t9, ra, 0
    jal   whole_text
    addiu s3, a3, 0
    addiu ra, t9, 0
    jr    ra
    nop

split_text:
    addiu t9, ra, 0
    jal   whole_text
    nop
    addiu ra, t9, 0
    addiu v0, zero, 0
    addiu t0, zero, 0
    j     $261B40
    addiu a2, zero, 10

text_ended:
    lw    t0, come_back(at)
    nop
    beqz  t0, .over
    nop
    sw    zero, come_back(at)
    j     $13A390
    addiu s4, t0, 0
.over:
    j     $13A5E8
    sw    v1, finished(at)

; Add the letters to the glyphs the game keeps in its texture, and fill the table of their places.
keep_letters:
    addiu sp, sp, -16
    sw    ra, 0(sp)
    jal   $139930
    nop
    la    t0, glyphs
    addiu t1, zero, glyph_count
    la    t2, style
    la    t3, cells
    lw    t9, texture(t2)
    lhu   t4, kept_x(t2)
    lhu   t5, kept_y(t2)
    addiu t3, t3, 4
.glyph:
    beqz  t1, .kept
    slti  t6, t5, 240
    addiu t7, t5, 0
    bnez  t6, .half
    addiu t8, zero, 36
    addiu t7, t5, -240
    addiu t8, zero, 44
.half:
    sll   t8, t8, 24
    sll   t7, t7, 16
    or    t7, t7, t8
    or    t7, t7, t4
    sw    t7, 0(t3)
    sll   t6, t5, 8
    addu  t6, t6, t9
    srl   t7, t4, 1
    addu  t6, t6, t7
    addiu t7, zero, 24
.row:
    lw    a0, 0(t0)
    lw    a1, 4(t0)
    lw    a2, 8(t0)
    addiu t0, t0, 12
    sw    a0, 0(t6)
    sw    a1, 4(t6)
    sw    a2, 8(t6)
    addiu t7, t7, -1
    bnez  t7, .row
    addiu t6, t6, 256
    addiu t4, t4, 24
    slti  t6, t4, 504
    bnez  t6, .same_row
    addiu t1, t1, -1
    addiu t4, zero, 0
    addiu t5, t5, 24
.same_row:
    b     .glyph
    addiu t3, t3, 4
.kept:
    sh    t4, next_x(t2)
    sh    t5, next_y(t2)
    sh    t4, kept_x(t2)
    sh    t5, kept_y(t2)
    lw    ra, 0(sp)
    nop
    jr    ra
    addiu sp, sp, 16

; The width of the string at a0 in the style that is set: with a1, its width, and without, where to
; start it for its middle to be at zero. Of several lines, the widest. As the game's own did, it
; follows the codes that set the size of what comes after them.
measure:
    addiu t9, ra, 0
    la    t7, style
    addiu v0, zero, 0
    addiu v1, zero, 0
    addiu a2, zero, 0       ; where to come back to from a text kept elsewhere
    addiu a3, zero, 0       ; and from a name
.next:
    lbu   t0, 0(a0)
    nop
    beqz  t0, .ended
    addiu a0, a0, 1
    lui   t1, %hi(letters)
    addu  t1, t1, t0
    lbu   t2, %lo(letters)(t1)
    addiu t3, zero, $0A
    bnez  t2, .letter
    addiu t4, t0, -$2E
    beq   t0, t3, .line
    sltiu t5, t4, 16
    bnez  t5, .code
    addiu t4, t0, -$1B
    sltiu t5, t4, 5
    bnez  t5, .elsewhere
    lbu   t1, 0(a0)
    addiu t3, zero, $82
    beqz  t1, .ended
    addiu a0, a0, 1
    bne   t0, t3, .wide
    addiu t4, t1, -$60
    sltiu t5, t4, $3B
    beqz  t5, .wide
    lui   t5, %hi(wide_letters)
    addu  t5, t5, t4
    lbu   t2, %lo(wide_letters)(t5)
    nop
    beqz  t2, .wide
    nop
.letter:
    lh    t3, two_sizes(t7)
    lhu   t4, style_width(t7)
    beqz  t3, .sized
    lui   t1, %hi(advances)
    lhu   t4, first_width(t7)
.sized:
    addu  t1, t1, t2
    lbu   t5, %lo(advances)(t1)
    nop
    mult  t4, t5
    mflo  t4
    addiu t4, t4, 12
    addiu t5, zero, 24
    divu  t4, t5
    mflo  t4
    b     .next
    addu  v0, v0, t4

.wide:
    lh    t3, two_sizes(t7)
    lh    t4, style_advance(t7)
    beqz  t3, .add
    sll   t0, t0, 8
    or    t0, t0, t1
    la    t5, second_set
.set:
    lhu   t6, 0(t5)
    lhu   t8, 2(t5)
    beqz  t6, .first
    sltu  t6, t0, t6
    bnez  t6, .other
    sltu  t6, t0, t8
    bnez  t6, .in_set
    lhu   t8, 4(t5)
.other:
    b     .set
    addiu t5, t5, 6
.in_set:
    addu  t8, t8, t7
    lb    t8, 0(t8)
    lh    t4, second_advance(t7)
    bnez  t8, .add
    nop
.first:
    lh    t4, first_advance(t7)
    nop
.add:
    b     .next
    addu  v0, v0, t4

.code:
    addiu t4, t0, -$2E
    beqz  t4, .line
    addiu t5, t4, -1
    beqz  t5, .ended
    addiu t5, t4, -12
    bgez  t5, .name
    lbu   t6, 0(a0)
    addiu a0, a0, 1
    addiu t5, t4, -4
    beqz  t5, .set_width
    addiu t5, t4, -6
    bnez  t5, .next
    nop
    sh    t6, style_advance(t7)
    b     .next
    sh    zero, two_sizes(t7)
.set_width:
    sh    t6, style_width(t7)
    b     .next
    sh    zero, two_sizes(t7)
.name:
    sll   t5, t5, 2
    lui   t6, %hi(names)
    addu  t6, t6, t5
    addiu a3, a0, 0
    lw    a0, %lo(names)(t6)
    b     .next
    nop

.elsewhere:
    addiu t8, a0, 0
    move  t6, v0
    addiu v0, t0, 0
    jal   text_elsewhere
    nop
    move  v0, t6
    addiu a2, t8, 0
    b     .next
    addiu a0, t0, 0

.line:
    slt   t3, v1, v0
    beqz  t3, .new_line
    nop
    move  v1, v0
.new_line:
    b     .next
    addiu v0, zero, 0

.ended:
    beqz  a3, .no_name
    nop
    addiu a0, a3, 0
    b     .next
    addiu a3, zero, 0
.no_name:
    beqz  a2, .over
    nop
    addiu a0, a2, 0
    b     .next
    addiu a2, zero, 0
.over:
    slt   t3, v0, v1
    beqz  t3, .widest
    addiu ra, t9, 0
    move  v0, v1
.widest:
    bnez  a1, .whole
    srl   v0, v0, 0
    srl   v0, v0, 1
    negu  v0, v0
.whole:
    jr    ra
    nop

width_of:
    j     measure
    addiu a1, zero, 1

; The width of the string at a0 with characters as wide as a cell, whatever style is set. It is kept
; in one byte, so half of it, rounded up.
half_width_of:
    addiu sp, sp, -32
    sw    ra, 0(sp)
    la    t0, style
    lw    t1, style_width(t0)
    lw    t2, style_advance(t0)
    lhu   t3, two_sizes(t0)
    sw    t1, 4(sp)
    sw    t2, 8(sp)
    sw    t3, 12(sp)
    addiu t1, zero, 24
    sh    t1, style_width(t0)
    sh    t1, style_advance(t0)
    sh    zero, two_sizes(t0)
    jal   measure
    addiu a1, zero, 1
    la    t0, style
    lw    t1, 4(sp)
    lw    t2, 8(sp)
    lw    t3, 12(sp)
    sw    t1, style_width(t0)
    sw    t2, style_advance(t0)
    sh    t3, two_sizes(t0)
    lw    ra, 0(sp)
    addiu v0, v0, 1
    srl   v0, v0, 1
    sltiu t0, v0, 256
    bnez  t0, .fits
    addiu sp, sp, 32
    addiu v0, zero, 255
.fits:
    jr    ra
    nop

frame_of:                   ; v0 is what a line kept of a link, s0 the frame's place and size
    lh    t0, 0(v0)
    lh    t1, 2(v0)
    lbu   t2, 4(v0)
    la    t3, dialogue_style
    lb    t4, 16(t3)
    lb    t5, 17(t3)
    mult  t2, t4
    mflo  t2
    addiu t4, zero, 12
    divu  t2, t4
    mflo  t2
    addiu t5, t5, 1
    sh    t0, 0(s0)
    sh    t1, 2(s0)
    sh    t2, 4(s0)
    jr    ra
    sh    t5, 6(s0)

frame_width:                ; from that, in a1, and the size of a character, in a0
    mult  a1, a0
    mflo  a0
    addiu t0, zero, 12
    divu  a0, t0
    mflo  a0
    jr    ra
    nop

; a0 points at the second line and v0 is the first byte of the game's opening quote.
speaker_line:
    lbu   t2, 0(a0)
    lui   t3, %hi(quotes)
    addu  t3, t3, t2
    lbu   t3, %lo(quotes)(t3)
    lb    a2, 0(a0)
    bnez  t3, .speaker
    addiu a3, zero, 0
    j     $220EE8
    nop
.speaker:
    j     $220F48           ; where it answers with t0, which is 1
    nop

; What opens the words said in the text from a0 to a1: the game's own quotes, or one of the pack's
; at the start of a line. Its address, or a1.
find_quote:
    addiu t3, zero, $81
    addiu t4, zero, $0A
.next:
    sltu  t0, a0, a1
    beqz  t0, .none
    lbu   t0, 0(a0)
    lbu   t1, 1(a0)
    beq   t0, t4, .line
    nop
    bne   t0, t3, .other
    addiu t2, t1, -$75
    beqz  t2, .found
    addiu t2, t1, -$69
    beqz  t2, .found
    nop
.other:
    sltiu t2, t0, $81
    bnez  t2, .one
    addiu t2, t0, -$A0
    sltiu t2, t2, $40
    bnez  t2, .one
    sltiu t2, t0, $FD
    beqz  t2, .one
    nop
    b     .next
    addiu a0, a0, 2
.line:
    lui   t2, %hi(quotes)
    addu  t2, t2, t1
    lbu   t2, %lo(quotes)(t2)
    addiu a0, a0, 1
    bnez  t2, .found
    nop
    b     .next
    nop
.one:
    b     .next
    addiu a0, a0, 1
.none:
    move  a0, a1
.found:
    jr    ra
    move  v0, a0

; Fill a0 with a line as wide as the link at s1: the game's own underlines, and pieces of one.
underline:
    addiu sp, sp, -16
    sw    ra, 0(sp)
    sw    a0, 4(sp)
    addiu a0, s1, 0
    jal   measure
    addiu a1, zero, 1
    lw    a0, 4(sp)
    la    t0, style
    lh    t0, style_advance(t0)
    addiu t1, zero, $81
    addiu t2, zero, $51
.whole:
    slt   t3, v0, t0
    bnez  t3, .rest
    slti  t3, v0, 2
    sb    t1, 0(a0)
    sb    t2, 1(a0)
    subu  v0, v0, t0
    b     .whole
    addiu a0, a0, 2
.rest:
    addiu t1, zero, $FF
.piece:
    bnez  t3, .drawn
    addiu v0, v0, -3
    sb    t1, 0(a0)
    addiu a0, a0, 1
    b     .piece
    slti  t3, v0, 2
.drawn:
    sb    zero, 0(a0)
    lw    ra, 0(sp)
    nop
    jr    ra
    addiu sp, sp, 16

; How many bytes the string at a0 would have, were it as wide in the game's own characters.
wide_length:
    addiu t9, ra, 0
    addiu a2, zero, 0
    addiu a3, zero, 0
.next:
    lbu   v0, 0(a0)
    nop
    beqz  v0, .ended
    addiu a0, a0, 1
    lui   t1, %hi(letters)
    addu  t1, t1, v0
    lbu   t2, %lo(letters)(t1)
    addiu t4, v0, -$1B
    bnez  t2, .letter
    sltiu t5, t4, 5
    beqz  t5, .own
    nop
    jal   text_elsewhere
    addiu t8, a0, 0
    addiu a2, t8, 0
    b     .next
    addiu a0, t0, 0
.own:
    lbu   t1, 0(a0)
    nop
    beqz  t1, .next
    addiu a3, a3, 24
    b     .next
    addiu a0, a0, 1
.letter:
    lui   t1, %hi(advances)
    addu  t1, t1, t2
    lbu   t1, %lo(advances)(t1)
    b     .next
    addu  a3, a3, t1
.ended:
    beqz  a2, .over
    addiu a0, a2, 0
    b     .next
    addiu a2, zero, 0
.over:
    addiu a3, a3, 6
    addiu t0, zero, 12
    divu  a3, t0
    mflo  v0
    addiu ra, t9, 0
    jr    ra
    nop

print_battle_line:
    lui   a1, %hi(battle_buffer)
    j     $2F7950
    addiu a1, a1, %lo(battle_buffer)

clear_battle_line:
    lui   t0, %hi(battle_buffer)
    j     $19DF28
    sb    zero, %lo(battle_buffer)(t0)

.align 4
names:
    .word $558573, $55857E, $55858F, $5585B6
; The characters that may have the second of two sizes: from, up to, and the field that says so.
second_set:
    .half $8260, $827A, 75
    .half $8281, $829B, 76
    .half $829F, $82F2, 77
    .half $8340, $8492, 78
    .half $8140, $889F, 79
    .half 0, 0, 0
";
