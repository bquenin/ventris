//! Shift-JIS / CP932 + half-width ASCII encoding and decoding for Warship Gunner 2 Portable.
//!
//! The game's text is NUL-terminated Shift-JIS (JIS X 0208 + CP932 row 13 NEC specials + the
//! game's 104 extra kanji table at `0x089d9f50`) with single-byte half-width ASCII (`0x20..=0x7E`)
//! and inline ASCII control tags (`#c...`, `#U...`, `~p...`, etc.) kept verbatim in text.
//!
//! Any control byte `< 0x20` other than `\n`, or any raw byte that is not a valid Shift-JIS /
//! ASCII character, is written losslessly as `{B:XX}` so every script round-trips byte for byte.

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::error::{Result, text_error};
use crate::shift_jis;
use crate::text::{Token, from_hex, tokens};

/// CP932 NEC special characters (row 13, `0x8740..=0x879C`) and IBM extension `0xFBFC` (`髙`)
/// that sit outside pure JIS X 0208 (`shift_jis.tbl`) and are present in `CHR.BIN[1]`.
pub const CP932_EXTRA: &[(u16, char)] = &[
    (0x8740, '①'),
    (0x8741, '②'),
    (0x8742, '③'),
    (0x8743, '④'),
    (0x8744, '⑤'),
    (0x8745, '⑥'),
    (0x8746, '⑦'),
    (0x8747, '⑧'),
    (0x8748, '⑨'),
    (0x8749, '⑩'),
    (0x874A, '⑪'),
    (0x874B, '⑫'),
    (0x874C, '⑬'),
    (0x874D, '⑭'),
    (0x874E, '⑮'),
    (0x874F, '⑯'),
    (0x8750, '⑰'),
    (0x8751, '⑱'),
    (0x8752, '⑲'),
    (0x8753, '⑳'),
    (0x8754, 'Ⅰ'),
    (0x8755, 'Ⅱ'),
    (0x8756, 'Ⅲ'),
    (0x8757, 'Ⅳ'),
    (0x8758, 'Ⅴ'),
    (0x8759, 'Ⅵ'),
    (0x875A, 'Ⅶ'),
    (0x875B, 'Ⅷ'),
    (0x875C, 'Ⅸ'),
    (0x875D, 'Ⅹ'),
    (0x875F, '㍉'),
    (0x8760, '㌔'),
    (0x8761, '㌢'),
    (0x8762, '㍍'),
    (0x8763, '㌘'),
    (0x8764, '㌧'),
    (0x8765, '㌃'),
    (0x8766, '㌶'),
    (0x8767, '㍑'),
    (0x8768, '㍗'),
    (0x8769, '㌍'),
    (0x876A, '㌦'),
    (0x876B, '㌣'),
    (0x876C, '㌫'),
    (0x876D, '㍊'),
    (0x876E, '㌻'),
    (0x876F, '㎜'),
    (0x8770, '㎝'),
    (0x8771, '㎞'),
    (0x8772, '㎎'),
    (0x8773, '㎏'),
    (0x8774, '㏄'),
    (0x8775, '㎡'),
    (0x877E, '㍻'),
    (0x8780, '〝'),
    (0x8781, '〟'),
    (0x8782, '№'),
    (0x8783, '㏍'),
    (0x8784, '℡'),
    (0x8785, '㊤'),
    (0x8786, '㊥'),
    (0x8787, '㊦'),
    (0x8788, '㊧'),
    (0x8789, '㊨'),
    (0x878A, '㈱'),
    (0x878B, '㈲'),
    (0x878C, '㈹'),
    (0x878D, '㍾'),
    (0x878E, '㍽'),
    (0x878F, '㍼'),
    (0x8790, '≒'),
    (0x8791, '≡'),
    (0x8792, '∫'),
    (0x8793, '∮'),
    (0x8794, '∑'),
    (0x8795, '√'),
    (0x8796, '⊥'),
    (0x8797, '∠'),
    (0x8798, '∟'),
    (0x8799, '⊿'),
    (0x879A, '∵'),
    (0x879B, '∩'),
    (0x879C, '∪'),
    (0xFBFC, '髙'),
];

/// The 104 extra Shift-JIS kanji in the game's binary-search table at `0x089d9f50` (bank 512,
/// font glyph indices `903..=1006`).
pub const EXTRA_KANJI: &[(u16, char)] = &[
    (0x98A5, '丼'),
    (0x98D4, '儘'),
    (0x98FC, '傲'),
    (0x994E, '儂'),
    (0x9980, '凰'),
    (0x99E5, '吝'),
    (0x99E9, '咎'),
    (0x99EA, '呟'),
    (0x99F4, '咆'),
    (0x9A4B, '哮'),
    (0x9A65, '啼'),
    (0x9A67, '喩'),
    (0x9A6B, '嗅'),
    (0x9A6C, '嗟'),
    (0x9A6F, '嗤'),
    (0x9A7B, '嘴'),
    (0x9A99, '囮'),
    (0x9AC6, '堡'),
    (0x9BA6, '屹'),
    (0x9BB3, '峙'),
    (0x9BC1, '崔'),
    (0x9C57, '弩'),
    (0x9C61, '彗'),
    (0x9C98, '恫'),
    (0x9C9C, '惧'),
    (0x9CB1, '愕'),
    (0x9CC6, '愴'),
    (0x9CF7, '戈'),
    (0x9D43, '戮'),
    (0x9D58, '拗'),
    (0x9D5C, '拿'),
    (0x9D68, '拮'),
    (0x9D86, '揉'),
    (0x9D98, '攪'),
    (0x9D9E, '撼'),
    (0x9DB1, '擲'),
    (0x9E58, '杞'),
    (0x9E67, '枷'),
    (0x9E6C, '柩'),
    (0x9E8A, '條'),
    (0x9EBD, '椰'),
    (0x9ECF, '槃'),
    (0x9ED4, '榜'),
    (0x9ED6, '榴'),
    (0x9F42, '檻'),
    (0x9F72, '殲'),
    (0x9F80, '麾'),
    (0x9FAD, '洒'),
    (0x9FB7, '濤'),
    (0x9FB8, '涅'),
    (0xE057, '澹'),
    (0xE079, '炸'),
    (0xE081, '焉'),
    (0xE095, '熾'),
    (0xE0A3, '爛'),
    (0xE0C2, '狡'),
    (0xE0C8, '猜'),
    (0xE0CF, '猾'),
    (0xE0EA, '瑕'),
    (0xE0F8, '璧'),
    (0xE177, '痍'),
    (0xE183, '痺'),
    (0xE1D4, '瞞'),
    (0xE1E0, '矜'),
    (0xE1FB, '磊'),
    (0xE2B3, '箋'),
    (0xE2C4, '籠'),
    (0xE2D5, '籃'),
    (0xE2FC, '紆'),
    (0xE34A, '絆'),
    (0xE359, '綺'),
    (0xE3A9, '罠'),
    (0xE3B5, '羞'),
    (0xE3C4, '翔'),
    (0xE450, '膠'),
    (0xE47E, '艤'),
    (0xE485, '艱'),
    (0xE553, '藉'),
    (0xE690, '謳'),
    (0xE69D, '譚'),
    (0xE6CB, '賤'),
    (0xE6D1, '贄'),
    (0xE6D2, '贅'),
    (0xE6DC, '贖'),
    (0xE6F8, '蹂'),
    (0xE74F, '躇'),
    (0xE753, '躊'),
    (0xE757, '躙'),
    (0xE761, '軋'),
    (0xE780, '轢'),
    (0xE7AF, '遽'),
    (0xE7B0, '邁'),
    (0xE7F5, '鋏'),
    (0xE872, '鑽'),
    (0xE87D, '閘'),
    (0xE888, '闊'),
    (0xE8F5, '頷'),
    (0xE978, '騙'),
    (0xE988, '驤'),
    (0xE9D2, '鰓'),
    (0xEA4B, '鵺'),
    (0xEA74, '黎'),
    (0xEAA1, '遙'),
    (0xFBFC, '髙'),
];

static EXTRA_DECODE: LazyLock<HashMap<u16, char>> = LazyLock::new(|| {
    let mut map = HashMap::new();
    for &(code, ch) in CP932_EXTRA {
        map.insert(code, ch);
    }
    for &(code, ch) in EXTRA_KANJI {
        map.insert(code, ch);
    }
    map
});

/// Reverse lookup from Unicode character to its native Shift-JIS 2-byte code (preferring JIS X 0208
/// Level 1/non-kanji first, then CP932 row 13, then the 104 extra kanji table).
static SJIS_ENCODE: LazyLock<HashMap<char, u16>> = LazyLock::new(|| {
    let mut map = HashMap::new();
    // 1. Standard JIS X 0208 codes that exist in CHR.BIN[1] (0x8140..=0x9872).
    for lead in 0x81u8..=0x98u8 {
        for trail in 0x40u8..=0xFCu8 {
            if trail == 0x7F {
                continue;
            }
            let code = u16::from_be_bytes([lead, trail]);
            if code > 0x9872 {
                continue;
            }
            if let Some(ch) = shift_jis::character(lead, trail) {
                map.entry(ch).or_insert(code);
            }
        }
    }
    // 2. CP932 row 13 NEC specials (`0x8740..=0x879C`) & `0xFBFC`.
    for &(code, ch) in CP932_EXTRA {
        map.entry(ch).or_insert(code);
    }
    // 3. The 104 extra kanji table (all mapped to font slots 903..=1006).
    for &(code, ch) in EXTRA_KANJI {
        map.entry(ch).or_insert(code);
    }
    // 4. Remaining JIS X 0208 Level 2 kanji (for lossless round-trip of any original text).
    for lead in 0x98u8..=0xEAu8 {
        if (0xA0..=0xDF).contains(&lead) {
            continue;
        }
        for trail in 0x40u8..=0xFCu8 {
            if trail == 0x7F {
                continue;
            }
            let code = u16::from_be_bytes([lead, trail]);
            if code <= 0x9872 {
                continue;
            }
            if let Some(ch) = shift_jis::character(lead, trail) {
                map.entry(ch).or_insert(code);
            }
        }
    }
    map
});

/// Decode a two-byte Shift-JIS/CP932 code into a Unicode character, if known.
pub fn decode_sjis(lead: u8, trail: u8) -> Option<char> {
    if let Some(ch) = shift_jis::character(lead, trail) {
        return Some(ch);
    }
    EXTRA_DECODE.get(&u16::from_be_bytes([lead, trail])).copied()
}

/// Whether `ch` has a native glyph in `CHR.BIN[1]` (half-width ASCII `0x20..=0x7E`, JIS X 0208
/// non-kanji/Level-1 `0x8140..=0x9872`, CP932 row 13, or the 104 extra kanji table).
pub fn is_native_char(ch: char) -> bool {
    if ch == '\n' || (' '..='~').contains(&ch) {
        return true;
    }
    if let Some(&code) = SJIS_ENCODE.get(&ch) {
        return code <= 0x9872 || EXTRA_DECODE.contains_key(&code);
    }
    false
}

/// Native Shift-JIS 2-byte code for `ch`, if any.
pub fn native_sjis(ch: char) -> Option<u16> {
    SJIS_ENCODE.get(&ch).copied()
}

/// Whether `raw` starts with a literal `{B:...}` sequence that `encode` would otherwise parse as a
/// byte-escape tag.
fn starts_with_byte_tag(raw: &[u8]) -> bool {
    if !raw.starts_with(b"{B:") {
        return false;
    }
    for &b in &raw[3..] {
        if b == b'}' {
            return true;
        }
        if b == b'{' || b == b'\n' {
            return false;
        }
    }
    false
}

/// Decode raw game bytes (without the trailing NUL) into a lossless ventris script string.
pub fn decode(raw: &[u8]) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        let b = raw[i];
        if (matches!(b, 0x81..=0x9F | 0xE0..=0xFC)) && i + 1 < raw.len() {
            let b2 = raw[i + 1];
            if let Some(ch) = decode_sjis(b, b2) {
                out.push(ch);
                i += 2;
                continue;
            }
        }
        if b == b'{' && starts_with_byte_tag(&raw[i..]) {
            out.push_str("{B:7B}");
        } else if b == b'\n' || (0x20..=0x7E).contains(&b) {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("{{B:{b:02X}}}"));
        }
        i += 1;
    }
    out
}

/// Encode a ventris script string into game bytes (without trailing NUL), using `custom` for any
/// characters added to `CHR.BIN[1]` (single byte for narrow half-width slots `0x7F`/`0xA0..=0xDF`,
/// or two bytes for full-width Shift-JIS slots).
pub fn encode(text: &str, custom: &HashMap<char, Vec<u8>>) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len());
    for token in tokens(text) {
        match token {
            Token::Tag { name: "B", value: Some(hex), .. } => {
                let bytes =
                    from_hex(hex).ok_or_else(|| crate::error::Error::Text(format!("bad hex in {{B:{hex}}}")))?;
                if bytes.is_empty() {
                    return text_error("empty {B:} tag");
                }
                if bytes.contains(&0) {
                    return text_error("{B:...} cannot contain a NUL byte (00)");
                }
                out.extend_from_slice(&bytes);
            }
            Token::Tag { raw, .. } => {
                // Any other brace sequence not recognized as a tag is literal ASCII if valid.
                if raw.is_ascii() {
                    out.extend_from_slice(raw.as_bytes());
                } else {
                    return text_error(format!("unknown tag {raw}"));
                }
            }
            Token::Char('\n') => out.push(b'\n'),
            Token::Char(ch) if (' '..='~').contains(&ch) => out.push(ch as u8),
            Token::Char(ch) => {
                if let Some(bytes) = custom.get(&ch) {
                    out.extend_from_slice(bytes);
                } else if let Some(code) = native_sjis(ch) {
                    out.extend_from_slice(&code.to_be_bytes());
                } else {
                    return text_error(format!("character '{ch}' (U+{:04X}) has no encoding in this font", ch as u32));
                }
            }
        }
    }
    Ok(out)
}
