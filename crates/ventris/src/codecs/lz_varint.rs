//! LZ77 with variable-length numbers and counts packed in nibbles, as used by Super Robot Wars Z
//! (PlayStation 2) for nearly every file of its disc.
//!
//! Numbers are written a byte at a time, the most significant first: `value = value << 7 | byte`,
//! until the value's lowest bit is set; the number is then `value >> 1`. A block is a header of
//! such numbers followed by the stream:
//!
//! ```text
//! size        the number of bytes the block expands to
//! flags       bits 1-4: the window is 1 << (bits + 8) bytes
//! extra       present only when bit 6 of the flags is set, and either the window is smaller than
//!             the size or the flags' bits 0 and 5 are not exactly 1 and 0
//! reserved    a number; 0 in every block seen
//! ```
//!
//! The stream is a run of groups until the output is full. A group starts with a byte whose low
//! nibble is how many literal bytes follow and whose high nibble is how many matches follow them; a
//! nibble of 0 means a number follows instead. Then come the literals, then the matches. A match is
//! a byte `c`: its distance is `c & 0xF` shifted right once when bit 0 of that is set, and
//! otherwise a number whose first bits are that nibble and which goes on in the next bytes; its
//! length is `c >> 4`, or a number when that is 0. Both are one more than written. A match copies
//! byte by byte from that far back, so it may overlap what it writes. The stream ends as soon as
//! the output is full, even in the middle of a group.
//!
//! This is what the game's decompressor does (0x1C6C40 reads the header and 0x1C6D70 the stream, in
//! the program of version 1.04). `compress` writes a block it reads: not byte for byte the one the
//! game's makers wrote, so text that is not changed keeps the block it came in.

use crate::error::{Error, Result};

fn codec_error<T>(message: impl Into<String>) -> Result<T> {
    Err(Error::Codec(message.into()))
}

/// The number that starts at `position`, continuing from `value` (0 for a number of its own), and
/// where the next one starts.
fn number(data: &[u8], mut position: usize, mut value: u64) -> Result<(usize, usize)> {
    loop {
        let Some(&byte) = data.get(position) else {
            return codec_error("a number runs past the end of the block");
        };
        position += 1;
        value = value << 7 | u64::from(byte);
        if value & 1 == 1 {
            let value = usize::try_from(value >> 1).map_err(|_| Error::Codec("a number is too large".into()))?;
            return Ok((value, position));
        }
        if value >> 56 != 0 {
            return codec_error("a number is too large");
        }
    }
}

/// What a block's header says, and where its stream starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// How many bytes the block expands to.
    pub size: usize,
    pub flags: usize,
    /// The window, in bytes, that matches reach back into.
    pub window: usize,
    /// Where the stream starts, counted from the start of the block.
    pub stream: usize,
}

/// The header of the block that starts at `start` of `data`.
pub fn header(data: &[u8], start: usize) -> Result<Header> {
    let (size, position) = number(data, start, 0)?;
    let (flags, mut position) = number(data, position, 0)?;
    let window = 1usize << ((flags >> 1 & 0xF) + 8);
    if (window < size || flags & 0x21 != 1) && flags & 0x40 != 0 {
        position = number(data, position, 0)?.1;
    }
    let position = number(data, position, 0)?.1;
    Ok(Header { size, flags, window, stream: position - start })
}

/// Expand the block that starts at `start` of `data`. Returns what it expands to and where in `data`
/// the block ends, which is where the next one may start.
pub fn decompress(data: &[u8], start: usize) -> Result<(Vec<u8>, usize)> {
    expand(data, start, usize::MAX)
}

/// The first `most` bytes of what the block that starts at `start` of `data` expands to.
pub fn decompress_start(data: &[u8], start: usize, most: usize) -> Result<Vec<u8>> {
    Ok(expand(data, start, most)?.0)
}

fn expand(data: &[u8], start: usize, most: usize) -> Result<(Vec<u8>, usize)> {
    let header = header(data, start)?;
    let size = header.size.min(most);
    let mut out: Vec<u8> = Vec::with_capacity(size);
    let mut position = start + header.stream;
    while out.len() < size {
        let Some(&group) = data.get(position) else {
            return codec_error("the block ends before its output is full");
        };
        position += 1;
        let mut literals = usize::from(group & 0xF);
        if literals == 0 {
            (literals, position) = number(data, position, 0)?;
        }
        let mut matches = usize::from(group >> 4);
        if matches == 0 {
            (matches, position) = number(data, position, 0)?;
        }
        let Some(bytes) = position.checked_add(literals).and_then(|end| data.get(position..end)) else {
            return codec_error("literal bytes run past the end of the block");
        };
        out.extend_from_slice(bytes);
        position += literals;
        if out.len() >= size {
            break;
        }
        for _ in 0..matches {
            let Some(&code) = data.get(position) else {
                return codec_error("a match runs past the end of the block");
            };
            position += 1;
            let nibble = usize::from(code & 0xF);
            let distance = if nibble & 1 == 1 {
                nibble >> 1
            } else {
                let (distance, next) = number(data, position, nibble as u64)?;
                position = next;
                distance
            } + 1;
            let length = match usize::from(code >> 4) {
                0 => {
                    let (length, next) = number(data, position, 0)?;
                    position = next;
                    length
                }
                length => length,
            } + 1;
            if distance > out.len() {
                return codec_error(format!("a match reaches {distance} bytes back with {} written", out.len()));
            }
            let length = length.min(size - out.len());
            for _ in 0..length {
                out.push(out[out.len() - distance]);
            }
            if out.len() >= size {
                break;
            }
        }
    }
    out.truncate(size);
    Ok((out, position))
}

/// Write `value` as the scheme writes a number: seven bits in
/// the high bits of each byte, the last byte marked by its low bit.
fn write_number(out: &mut Vec<u8>, value: usize) {
    let mut places = 1;
    while value >> (7 * places) != 0 {
        places += 1;
    }
    write_places(out, value, places);
}

/// The lowest `places` groups of seven bits of `value`, as the bytes that end a number.
fn write_places(out: &mut Vec<u8>, value: usize, places: usize) {
    for place in (0..places).rev() {
        let last = u8::from(place == 0);
        out.push(((value >> (7 * place) & 0x7F) << 1) as u8 | last);
    }
}

/// How many bytes a number takes.
fn number_size(value: usize) -> usize {
    (1..).find(|places| value >> (7 * places) == 0).unwrap_or(1)
}

/// How many bytes follow a match's first byte to say its distance (already one less than the real one).
fn distance_places(distance: usize) -> usize {
    (0..).find(|places| distance >> (3 + 7 * places) == 0).unwrap_or(0)
}

/// How many bytes a match of `length` from `distance` back takes.
fn match_size(length: usize, distance: usize) -> usize {
    let length = length - 1;
    1 + distance_places(distance - 1) + if length < 16 { 0 } else { number_size(length) }
}

/// A run of three bytes starts a match worth looking for.
const SHORTEST: usize = 3;
/// How many earlier places are tried for a match, and how long one ends the search.
const TRIES: usize = 48;
const LONG_ENOUGH: usize = 192;
const HASH_BITS: u32 = 16;
const NOWHERE: u32 = u32::MAX;

/// Where each run of three bytes was last seen, and before that.
struct Seen {
    heads: Vec<u32>,
    before: Vec<u32>,
}

impl Seen {
    fn place(data: &[u8], at: usize) -> usize {
        let run = u32::from(data[at]) | u32::from(data[at + 1]) << 8 | u32::from(data[at + 2]) << 16;
        (run.wrapping_mul(0x9E37_79B1) >> (32 - HASH_BITS)) as usize
    }

    fn add(&mut self, data: &[u8], at: usize) {
        if at + SHORTEST <= data.len() {
            let place = Self::place(data, at);
            self.before[at] = self.heads[place];
            self.heads[place] = at as u32;
        }
    }

    /// The match at `at` that saves the most bytes: what it saves, its length and its distance.
    fn best(&self, data: &[u8], at: usize, window: usize) -> Option<(usize, usize, usize)> {
        if at + SHORTEST > data.len() {
            return None;
        }
        let mut best: Option<(usize, usize, usize)> = None;
        let mut from = self.heads[Self::place(data, at)];
        for _ in 0..TRIES {
            if from == NOWHERE || at - from as usize > window {
                break;
            }
            let start = from as usize;
            let longest = best.map_or(0, |(_, length, _)| length);
            // The byte that would make it longer than the best one is looked at first.
            if data.get(at + longest).is_some_and(|&byte| byte == data[start + longest]) {
                let length = data[at..].iter().zip(&data[start..]).take_while(|(a, b)| a == b).count();
                if length >= SHORTEST {
                    let saved = length.saturating_sub(match_size(length, at - start));
                    if saved > best.map_or(0, |(saved, _, _)| saved) {
                        best = Some((saved, length, at - start));
                    }
                }
                if length >= LONG_ENOUGH {
                    break;
                }
            }
            from = self.before[start];
        }
        best
    }
}

/// Write `data` as a block with the flags of the block it replaces, which say how far back a match
/// may reach.
pub fn compress(data: &[u8], flags: usize) -> Vec<u8> {
    let window = 1usize << ((flags >> 1 & 0xF) + 8);
    let mut out = Vec::with_capacity(data.len() / 2 + 16);
    write_number(&mut out, data.len());
    write_number(&mut out, flags);
    if (window < data.len() || flags & 0x21 != 1) && flags & 0x40 != 0 {
        // The game reads this number and drops it.
        write_number(&mut out, 0);
    }
    write_number(&mut out, 0);

    let mut seen = Seen { heads: vec![NOWHERE; 1 << HASH_BITS], before: vec![NOWHERE; data.len()] };
    // One group: the literals from `literals_from` to `literals_to`, then the matches.
    let mut literals_from = 0;
    let mut literals_to = 0;
    let mut matches: Vec<(usize, usize)> = Vec::new();
    let mut at = 0;
    let mut found = seen.best(data, 0, window);
    while at < data.len() {
        seen.add(data, at);
        let next = if at + 1 < data.len() { seen.best(data, at + 1, window) } else { None };
        // A better match one byte further on is worth a literal here.
        let taken = found.filter(|&(saved, _, _)| next.is_none_or(|(after, _, _)| after <= saved));
        let Some((_, length, distance)) = taken else {
            if !matches.is_empty() {
                write_group(&mut out, &data[literals_from..literals_to], &matches);
                matches.clear();
                literals_from = at;
            }
            at += 1;
            literals_to = at;
            found = next;
            continue;
        };
        matches.push((length, distance));
        // Long runs of one byte would otherwise chain every place to the one before it.
        let step = if length > 4096 { 64 } else { 1 };
        for inside in (at + 1..at + length).step_by(step) {
            seen.add(data, inside);
        }
        at += length;
        found = if at < data.len() { seen.best(data, at, window) } else { None };
    }
    if literals_from < literals_to || !matches.is_empty() {
        write_group(&mut out, &data[literals_from..literals_to], &matches);
    }
    out
}

fn write_group(out: &mut Vec<u8>, literals: &[u8], matches: &[(usize, usize)]) {
    let nibble = |count: usize| if count < 16 { count as u8 } else { 0 };
    // The last group may have no match: the output is full before its count would be used.
    let count = matches.len().max(1);
    out.push(nibble(literals.len()) | nibble(count) << 4);
    if nibble(literals.len()) == 0 {
        write_number(out, literals.len());
    }
    if nibble(count) == 0 {
        write_number(out, count);
    }
    out.extend_from_slice(literals);
    for &(length, distance) in matches {
        let (length, distance) = (length - 1, distance - 1);
        let places = distance_places(distance);
        let low = ((distance >> (7 * places)) << 1) as u8 | u8::from(places == 0);
        out.push(low | nibble(length) << 4);
        write_places(out, distance, places);
        if nibble(length) == 0 {
            write_number(out, length);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn written(value: usize) -> Vec<u8> {
        let mut bytes = Vec::new();
        write_number(&mut bytes, value);
        assert_eq!(bytes.len(), number_size(value));
        bytes
    }

    #[test]
    fn numbers_are_read_most_significant_first_until_the_low_bit_is_set() {
        assert_eq!(number(&[0x03], 0, 0).unwrap(), (1, 1));
        assert_eq!(number(&[0x7F], 0, 0).unwrap(), (63, 1));
        // 0x02 then 0x01: (0x02 << 7 | 0x01) >> 1 = 128.
        assert_eq!(number(&[0x02, 0x01], 0, 0).unwrap(), (128, 2));
        for value in [0, 1, 63, 64, 127, 128, 300, 4096, 524_032, 1 << 30] {
            let bytes = written(value);
            assert_eq!(number(&bytes, 0, 0).unwrap(), (value, bytes.len()), "{value}");
        }
        assert!(number(&[0x02], 0, 0).is_err());
    }

    #[test]
    fn a_block_of_literals_alone_expands_to_them() {
        // size 5, flags 0x11 (a window of 256 bytes), reserved 0; one group of five literals.
        let block = [written(5), written(0x11), written(0), vec![0x15], b"hello".to_vec()].concat();
        let (out, end) = decompress(&block, 0).unwrap();
        assert_eq!((out.as_slice(), end), (&b"hello"[..], block.len()));
        // The group's match count is never read once the output is full.
        let header = header(&block, 0).unwrap();
        assert_eq!((header.size, header.window, header.stream), (5, 256 << 8, 3));
    }

    #[test]
    fn a_match_copies_from_behind_and_may_overlap_what_it_writes() {
        // "ab", then one match: distance from the nibble 3 (odd, so 3 >> 1 = 1, plus 1 = 2), length
        // 5 + 1 = 6: "ababab". Then a group of one literal and no more matches.
        let stream = [vec![0x12], b"ab".to_vec(), vec![0x53], vec![0x11], b"!".to_vec()].concat();
        let block = [written(9), written(0x11), written(0), stream].concat();
        assert_eq!(decompress(&block, 0).unwrap().0, b"abababab!");
        // An even nibble starts a number for the distance: nibble 0 then 0x05 gives (0 << 7 | 5) >> 1
        // = 2, plus 1 = 3; length 2 + 1 = 3.
        let stream = [vec![0x13], b"xyz".to_vec(), vec![0x20, 0x05]].concat();
        let block = [written(6), written(0x11), written(0), stream].concat();
        assert_eq!(decompress(&block, 0).unwrap().0, b"xyzxyz");
    }

    #[test]
    fn a_block_that_lies_is_refused() {
        // A match that reaches back before the start.
        let block = [written(4), written(0x11), written(0), vec![0x11], b"a".to_vec(), vec![0x15]].concat();
        assert!(decompress(&block, 0).is_err());
        // Literals that run past the end.
        let block = [written(4), written(0x11), written(0), vec![0x14], b"ab".to_vec()].concat();
        assert!(decompress(&block, 0).is_err());
        // A block that stops before its output is full.
        let block = [written(4), written(0x11), written(0), vec![0x12], b"ab".to_vec()].concat();
        assert!(decompress(&block, 0).is_err());
    }

    #[test]
    fn what_is_compressed_expands_to_itself() {
        let text = b"the ship and the crew of the ship, and the ship again ".repeat(40);
        let mut mixed: Vec<u8> = (0..70_000u32).map(|at| (at.wrapping_mul(at) >> 7) as u8).collect();
        mixed.extend(vec![0; 9000]);
        mixed.extend_from_slice(&text);
        // 64 KB of nothing in common, so that a match of the end reaches further than two bytes say.
        let far = [&text[..200], &mixed[..70_000], &text[..200]].concat();
        for data in [&b""[..], b"a", b"ab", b"aaaa", b"abcabcabcabc", &[0; 40], &text, &mixed, &far] {
            // Windows of 256 bytes and of 64 KB, and flags that ask for the number the game drops.
            for flags in [0x01, 0x11, 0x51, 0x41, 0x71] {
                let block = compress(data, flags);
                assert_eq!(decompress(&block, 0).unwrap(), (data.to_vec(), block.len()), "{flags:#X} {}", data.len());
                assert_eq!(header(&block, 0).unwrap().flags, flags);
            }
        }
        assert!(compress(&text, 0x11).len() < text.len() / 10);
    }
}
