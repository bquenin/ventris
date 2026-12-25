//! Putting a translation into Super Robot Wars Z.
//!
//! Where text goes when it takes more room than the game's own:
//!
//! - A stage's lines, captions, conditions and glossary entries are pointed at by words of the
//!   stage's overlay. A longer one goes into the room other changed strings of the overlay leave, or
//!   to its end, and every word that held its address follows. The game expands an overlay into a
//!   megabyte before it copies it to its place, so it takes a longer one as it is.
//! - A battle line is found by its record's offset. A segment grows at its end.
//! - A string of the data lists or of the program is copied by the game's screens into fields whose
//!   sizes are as many as the screens. One that is longer than the game's own is therefore put in a
//!   new part of the program (`letters::added`) and three bytes that stand for it take its place;
//!   the drawing loop follows them. So do the lines of the summaries and the squads' names, which
//!   are in fields of a fixed size.
//! - The library's entries, the help pages, the credits and the prologue say how long their text is,
//!   and are written anew.
//!
//! The new part of the program is loaded after the room the stages' overlays are loaded in, and the
//! memory the game hands out starts after it: `MAX_HEAP_RISE` is how much of that memory a build may
//! take. A file that grows out of its sectors moves to a part of the disc that nothing uses: its place
//! is in the disc's directory and in `VMAP.DAT`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};

use crate::adapter::{BuildOptions, Built};
use crate::codecs::lz_varint;
use crate::error::{Error, Result, text_error};
use crate::fonts::Font;
use crate::layout::wrap_lines_within;
use crate::placement::share_room;
use crate::platforms::ps2::{self, Disc, Placed};
use crate::script::{Script, changes_by_place, string_name};
use crate::text::{Token, quoted, tokens};

use super::letters::{self, Letters};
use super::*;

/// The built-in fonts the letters are drawn from when a build is given none.
pub const FONTS: &[&str] = &["dejavu-condensed", "unifont"];
/// What opens something said or thought, in the game's own text and in a translation.
const OWN_QUOTES: [char; 2] = ['「', '（'];
const QUOTES: [char; 9] = ['"', '\'', '(', '“', '”', '„', '‘', '«', '‹'];

/// How large a body of text is drawn: how wide a character is, and how far one of the game's own
/// moves the pen, in pixels of a screen 640 wide.
#[derive(Clone, Copy)]
struct Size {
    width: usize,
    advance: usize,
}

/// A box that lines of dialogue are shown in.
struct DialogueBox {
    size: Size,
    width: usize,
    /// Whether each line of the text is one of the answers to choose from, and stays a line.
    answers: bool,
    name: &'static str,
}

/// The box of a scene with large portraits: 24 of the game's own characters, the most the game
/// itself puts on a line. Its frame is 525 pixels wide inside.
const SCENE: DialogueBox = DialogueBox {
    size: Size { width: 21, advance: 21 },
    width: SCENE_WIDTH,
    answers: false,
    name: "the dialogue box of a scene",
};
pub const SCENE_WIDTH: usize = 504;
/// The box over the map, which goes on to the edge of the screen: 21 of the game's own characters.
const MAP: DialogueBox = DialogueBox {
    size: Size { width: 20, advance: 20 },
    width: MAP_WIDTH,
    answers: false,
    name: "the dialogue box of the map",
};
pub const MAP_WIDTH: usize = 424;
const ANSWERS: DialogueBox = DialogueBox { answers: true, name: "the list of answers", ..MAP };
/// The first word of the record that shows a line: which portrait of a scene speaks, or that it is
/// a question with answers. With any other, the line is in the map's box or one as large.
const SCENE_RECORDS: [u32; 2] = [0, 2];
/// The lines a box shows: the speaker's name, and three more.
pub const DIALOGUE_LINES: usize = 4;
/// The game puts a line together, with the names it fills in, in 500 bytes.
pub const DIALOGUE_BYTES: usize = 400;
/// How many of the game's own characters the names a line fills in are taken to be.
const FILLED_IN: [(&str, usize); 5] =
    [("HERO", 5), ("HERO_FULL", 10), ("HERO_SHORT", 5), ("HERO_FAMILY", 5), ("SQUAD", 6)];

/// A caption of a place is one line: 23 of the game's own characters at most.
const CAPTION_SIZE: Size = Size { width: 24, advance: 24 };
pub const CAPTION_WIDTH: usize = 552;
/// The conditions of victory and defeat, after their numbers, and of the SR point, which has none. The
/// game's own have up to three lines, those of the SR point too.
const CONDITION_SIZE: Size = Size { width: 20, advance: 20 };
pub const CONDITION_WIDTH: usize = 464;
pub const POINT_WIDTH: usize = 494;
pub const CONDITION_LINES: usize = 3;

const BATTLE_SIZE: Size = Size { width: 22, advance: 22 };
/// A line of the battle band: 21 of the game's own characters, the most the game puts on one.
pub const BATTLE_WIDTH: usize = 462;
pub const BATTLE_TEXT_LINES: usize = 2;

const PROLOGUE_SIZE: Size = Size { width: 24, advance: 24 };
pub const PROLOGUE_WIDTH: usize = 528;

/// The end of the memory the game's own overlays are loaded in, where the memory it hands out
/// starts, and the places in the program that say so: a `lui` and the `addiu` that ends the
/// address, and a word.
const OVERLAYS_END: u32 = 0x78_9D00;
const HEAP_STARTS: [(u32, u32); 2] = [(0x10_01D0, 0x10_01D8), (0x14_0644, 0x14_0650)];
const HEAP_START_WORD: u32 = 0x3F_3FB4;
/// How many bytes higher a build may have that memory start: a megabyte, 1,048,576. The memory ends
/// below the stack, at about 0x1EFE000, wherever it starts, so whatever a build adds is taken from
/// it. The game does not check that a large block it asks for was given: one that was not would be
/// written at address 0, perhaps hours into a play.
///
/// The limit rests on what was left while the original game ran. Of the moments reached, a battle
/// takes the most: it asks for 5,358,592 bytes and 487,424 at once, keeps the map, and loads its
/// animations one at a time. With as much memory for the map as the game's largest takes
/// (4,990,912 bytes), the largest free piece was then never under 6.7 megabytes, and by the size of
/// the largest animation on the disc (1,032,192 bytes) it would be 6.0. In the scenes, on the map, in
/// the intermission, the library and a movie it was never under 11.2. So a build that takes all it
/// may still leaves about 5 for what was not reached, such as the end of the game with a full list of
/// units. Every string translated, at 1.3 times the length English is expected to have, takes 225,536
/// bytes.
const MAX_HEAP_RISE: u32 = 0x10_0000;
/// The header of the program's file that is of no use: the last, an empty part at `OVERLAYS_END`.
const UNUSED_PART: usize = 208;
/// The memory the game expands a stage's block in, before it copies the overlay to its place.
const STAGE_ROOM: usize = 0x10_0000;
/// What is left free after a grown overlay: the game clears a little after some of them.
const AFTER_OVERLAY: usize = 0x100;

/// Sectors of the disc that hold nothing, between the first files and the rest.
const EMPTY_SECTORS: std::ops::Range<u32> = 2_400..300_000;
const FILE_LIST: &str = "VMAP.DAT";
/// An entry of the list: a name, the first sector and how many.
const FILE_ENTRY: usize = 48;
const FILE_ENTRY_NAME: usize = 40;

/// Every block and pack entry the game reads starts on a multiple of this.
const BLOCK_ALIGNMENT: usize = 16;
/// A string in the game's data starts at a multiple of this or of twice it, with zeros before it.
const STRING_ALIGNMENT: usize = 8;

/// `make` of every item, on as many threads as the machine has.
fn in_parallel<T: Sync, R: Send>(items: &[T], make: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let made = Mutex::new(Vec::with_capacity(items.len()));
    let threads = std::thread::available_parallelism().map_or(1, usize::from).min(items.len());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some((index, item)) = {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    items.get(index).map(|item| (index, item))
                } {
                    let result = make(item);
                    made.lock().unwrap_or_else(PoisonError::into_inner).push((index, result));
                }
            });
        }
    });
    let mut made = made.into_inner().unwrap_or_else(PoisonError::into_inner);
    made.sort_by_key(|(index, _)| *index);
    made.into_iter().map(|(_, result)| result).collect()
}

/// What a build refuses, gathered so that a translator sees all of it at once.
#[derive(Default)]
struct Refusals(Vec<String>);

impl Refusals {
    /// The most that are shown one by one.
    const SHOWN: usize = 40;

    fn add(&mut self, name: &str, why: impl std::fmt::Display) {
        self.0.push(format!("string {name} {why}"));
    }

    fn check(self) -> Result<()> {
        match &self.0[..] {
            [] => Ok(()),
            [one] => text_error(one.clone()),
            all => {
                let shown = all[..all.len().min(Self::SHOWN)].join("\n  ");
                let more = all.len().saturating_sub(Self::SHOWN);
                let more = if more > 0 { format!("\n  and {more} more") } else { String::new() };
                text_error(format!("{} strings do not fit:\n  {shown}{more}", all.len()))
            }
        }
    }
}

/// A string the game makes the names of squads of, with its number among those of its kind. A saved game
/// keeps such a name as bytes, and those of a text kept elsewhere are its number, so the number has to
/// lead to the same text in every version of a pack: it depends on what the string is, and on nothing else.
#[derive(Clone, Copy)]
pub enum Saved {
    /// One of `SQUAD_NAME_PARTS`.
    Part(usize),
    /// A string of `map-squads`.
    MapSquad(usize),
    /// The name of a unit, by the first that has it.
    Unit(usize),
    /// What a pilot is called in the lists, by its record.
    Pilot(usize),
}

/// How many numbers are kept for the program's strings and the squads on the maps: more than there are.
const SAVED_PARTS: usize = 64;
const SAVED_MAP_SQUADS: usize = 512;
/// How many numbers there are for the strings a saved game may hold.
pub const SAVED_TEXTS: usize = SAVED_PARTS + SAVED_MAP_SQUADS + UNITS + (PILOTS.end - PILOTS.start) / PILOT_RECORD;

impl Saved {
    /// The number of the string among all of them.
    pub fn place(self) -> usize {
        match self {
            Saved::Part(part) => part,
            Saved::MapSquad(squad) => SAVED_PARTS + squad,
            Saved::Unit(unit) => SAVED_PARTS + SAVED_MAP_SQUADS + unit,
            Saved::Pilot(pilot) => SAVED_PARTS + SAVED_MAP_SQUADS + UNITS + pilot,
        }
    }
}

/// The game's own text of every string a saved game may hold, by its number.
pub fn own_saved_names(strings: &Strings, units: &HashMap<u32, usize>) -> BTreeMap<usize, Vec<u8>> {
    let mut names = BTreeMap::new();
    for section in [PROGRAM_SECTION, MAP_SQUADS_SECTION, DATA_LISTS_SECTION, PILOTS_SECTION] {
        for (number, name) in strings.sections.get(section).into_iter().flat_map(|(_, own)| own) {
            let string = match section {
                PROGRAM_SECTION => SQUAD_NAME_PARTS.iter().position(|part| part == number).map(Saved::Part),
                MAP_SQUADS_SECTION => Some(Saved::MapSquad(*number as usize)),
                DATA_LISTS_SECTION => units.get(number).map(|unit| Saved::Unit(*unit)),
                _ => (number % PILOT_STRIDE == 0).then_some(Saved::Pilot((number / PILOT_STRIDE) as usize)),
            };
            names.extend(string.map(|string| (string.place(), name.clone())));
        }
    }
    names
}

/// The texts the program's new part holds, by the bytes that stand for each. Their numbers are in this
/// order: the short ones, those a saved game may hold, and the others.
pub struct Elsewhere {
    short: Vec<Vec<u8>>,
    /// Every one is there, whatever the pack changes: a save made with an earlier version of the pack may
    /// have the number of a name that this one leaves as the game has it.
    saved: BTreeMap<usize, Vec<u8>>,
    /// Those of them that this build puts the number of in the game.
    saved_used: BTreeSet<usize>,
    long: Vec<Vec<u8>>,
    known: HashMap<Vec<u8>, usize>,
}

impl Elsewhere {
    /// With the game's own texts of the strings a saved game may hold, by `Saved::place`.
    pub fn new(saved: BTreeMap<usize, Vec<u8>>) -> Elsewhere {
        Elsewhere { short: Vec::new(), saved, saved_used: BTreeSet::new(), long: Vec::new(), known: HashMap::new() }
    }

    /// The bytes to put in a field that has room for `room`: the text, or what stands for it. None
    /// when the field is too small even for that, or no more texts can be numbered.
    pub fn fit(&mut self, text: Vec<u8>, room: usize) -> Option<Vec<u8>> {
        if text.len() <= room {
            return Some(text);
        }
        match room {
            0 | 1 => None,
            2 => self.in_two_bytes(text),
            _ => self.in_three_bytes(text),
        }
    }

    /// The same for a string a saved game may hold, in a field with room for three bytes or more. The
    /// text is there under its number even when it fits.
    pub fn fit_saved(&mut self, string: Saved, text: Vec<u8>, room: usize) -> Vec<u8> {
        let place = string.place();
        self.saved.insert(place, text.clone());
        if text.len() <= room {
            return text;
        }
        self.saved_used.insert(place);
        letters::pointer(letters::SHORT_POINTERS + place).to_vec()
    }

    fn in_two_bytes(&mut self, text: Vec<u8>) -> Option<Vec<u8>> {
        let index = self.short.iter().position(|known| *known == text).unwrap_or(self.short.len());
        if index == letters::SHORT_POINTERS {
            return None;
        }
        if index == self.short.len() {
            self.short.push(text);
        }
        Some(letters::short_pointer(index).to_vec())
    }

    /// The bytes to put where the game takes two, no more and no less.
    fn exactly_two(&mut self, text: Vec<u8>) -> Option<Vec<u8>> {
        if text.len() == 2 { Some(text) } else { self.in_two_bytes(text) }
    }

    /// The bytes to put where the game takes `room`, no more and no less.
    fn exactly(&mut self, text: Vec<u8>, room: usize) -> Option<Vec<u8>> {
        if text.len() == room {
            return Some(text);
        }
        let mut out = match room {
            0 | 1 => return None,
            _ if room.is_multiple_of(2) => self.in_two_bytes(text)?,
            _ => self.in_three_bytes(text)?,
        };
        while out.len() < room {
            out.extend(self.in_two_bytes(Vec::new())?);
        }
        Some(out)
    }

    fn in_three_bytes(&mut self, text: Vec<u8>) -> Option<Vec<u8>> {
        let index = *self.known.entry(text).or_insert_with_key(|text| {
            self.long.push(text.clone());
            self.long.len() - 1
        });
        let number = letters::SHORT_POINTERS + SAVED_TEXTS + index;
        (number < letters::LONG_POINTERS).then(|| letters::pointer(number).to_vec())
    }

    /// The same for a message that values are put into: its words between them are what is kept
    /// elsewhere, the longest first, so that the message with its values takes no more of the
    /// game's memory than its own did.
    fn fit_around_values(&mut self, text: &[u8], room: usize) -> Option<Vec<u8>> {
        let mut parts: Vec<(bool, Vec<u8>)> = Vec::new();
        for piece in pieces(text, Breaks::Byte) {
            let (is_value, bytes) = match piece {
                Piece::Value(value) => (true, value.to_vec()),
                words => (false, words.to_bytes()),
            };
            match parts.last_mut() {
                Some((false, words)) if !is_value => words.extend(bytes),
                _ => parts.push((is_value, bytes)),
            }
        }
        // What each run of words is made of: all of it, three bytes, or two.
        let mut sizes: Vec<usize> = parts.iter().map(|(_, bytes)| bytes.len()).collect();
        while sizes.iter().sum::<usize>() > room {
            let words = (0..parts.len()).filter(|at| !parts[*at].0);
            let longest = words.max_by_key(|at| sizes[*at]).filter(|at| sizes[*at] > 2)?;
            sizes[longest] = if sizes[longest] > 3 { 3 } else { 2 };
        }
        let mut out = Vec::new();
        for ((_, bytes), size) in parts.into_iter().zip(sizes) {
            out.extend(self.fit(bytes, size)?);
        }
        Some(out)
    }

    /// How many texts this build puts the number of in the game.
    fn count(&self) -> usize {
        let short = self.short.iter().filter(|text| !text.is_empty()).count();
        short + self.saved_used.len() + self.long.len()
    }

    pub fn texts(self) -> Vec<Vec<u8>> {
        let mut texts = self.short;
        texts.resize(letters::SHORT_POINTERS + SAVED_TEXTS, Vec::new());
        for (place, text) in self.saved {
            texts[letters::SHORT_POINTERS + place] = text;
        }
        texts.extend(self.long);
        texts
    }
}

/// The messages of the memory card that say how much room a save takes, in nines, and the number of
/// kilobytes the game writes over them.
const CARD_MESSAGES: [(u32, &str); 3] = [(3385888, "237"), (3386864, "237"), (3386992, "79")];
/// Where the program does that: three calls that copy the digits.
const CARD_MESSAGE_WRITES: [u32; 3] = [0x19_5420, 0x19_5448, 0x19_5470];
/// From a digit to its full-width form.
const WIDE_DIGITS: u32 = 0xFEE0;
/// The game's own space, as wide as its other characters.
const BLANK: char = '　';

/// How a pack's text becomes the game's: the letters drawn narrow, and the game's own characters.
struct Encoder<'a> {
    letters: Letters,
    looked_up: &'a HashMap<u16, usize>,
}

/// Whether the game's own font draws a character.
fn in_font(char: char, looked_up: &HashMap<u16, usize>) -> bool {
    CODES.get(&char).is_some_and(|code| glyph_of(*code, looked_up).is_some())
}

impl Encoder<'_> {
    fn decoded(&self, data: &[u8]) -> String {
        decode(data, Breaks::Byte, self.looked_up)
    }

    fn encode(&self, text: &str, breaks: Breaks) -> Result<Vec<u8>> {
        let narrow = letters::narrow_in(text, &|char| in_font(char, self.looked_up));
        encode_with(text, breaks, |char| {
            if narrow(char)
                && let Some(byte) = self.letters.byte(char)
            {
                return Some(vec![byte]);
            }
            CODES.get(&char).map(|code| code.to_be_bytes().to_vec())
        })
    }

    /// How far a character moves the pen, drawn as a narrow letter or as one of the game's own.
    fn advance(&self, char: char, narrow: bool, size: Size) -> usize {
        if narrow { self.letters.advance(char, size.width) } else { size.advance }
    }

    /// `text` with its lines broken at spaces to fit `limit` pixels.
    fn wrapped(&self, text: &str, size: Size, limit: usize) -> Result<String> {
        let narrow = letters::narrow_in(text, &|char| in_font(char, self.looked_up));
        let advance = |char: char| Ok(self.advance(char, narrow(char), size));
        wrap_lines_within(text, &advance, limit, &|tag, _| tag_characters(tag) * size.advance, &[])
    }

    /// How wide the widest line of `text` is.
    fn width(&self, text: &str, size: Size) -> usize {
        let narrow = letters::narrow_in(text, &|char| in_font(char, self.looked_up));
        let of_line = |line: &str| {
            let step = |token: &Token| match token {
                Token::Char(char) => self.advance(*char, narrow(*char), size),
                Token::Tag { name, .. } => tag_characters(name) * size.advance,
            };
            tokens(line).iter().map(step).sum::<usize>()
        };
        text.split('\n').map(of_line).max().unwrap_or(0)
    }

    /// `text` fitted to a box `limit` pixels wide and `most` lines tall, or why it cannot be.
    fn fitted(
        &self,
        text: &str,
        size: Size,
        limit: usize,
        most: usize,
        wrap: bool,
        what: &str,
    ) -> std::result::Result<String, String> {
        one_size(text)?;
        let text =
            if wrap { self.wrapped(text, size, limit).map_err(|error| error.to_string())? } else { text.to_string() };
        let lines = text.split('\n').count();
        if lines > most {
            return Err(format!("takes {lines} lines, and {what} shows {most}: shorten it"));
        }
        let width = self.width(&text, size);
        if wrap && width > limit {
            let word = text.split(['\n', ' ']).max_by_key(|word| self.width(word, size)).unwrap_or("");
            return Err(format!(
                "has {}, which is wider than {what}, {limit} pixels: break it in two or shorten it",
                quoted(word)
            ));
        }
        Ok(text)
    }
}

/// Refuse the tags that set the size of what follows them in text that is fitted to a box: the game's own
/// has none there, and it draws some of these texts in parts, so where one would end is not known.
fn one_size(text: &str) -> std::result::Result<(), String> {
    let sets_size = |name: &str| {
        let code = u8::from_str_radix(name, 16).ok();
        NAMED_CODES.iter().any(|(own, known)| SIZE_CODES.contains(own) && (*known == name || code == Some(*own)))
    };
    match tokens(text).iter().find(|token| sets_size(token.name())) {
        Some(tag) => {
            Err(format!("has {}, and lines are fitted to the size the game draws them in: take it out", tag.text()))
        }
        None => Ok(()),
    }
}

/// What is wrong with a tag of a string, `own` being the game's text of it.
///
/// The script has no byte alone, and a build cannot tell what one does: it may end a line, or start a code
/// that takes the character after it for its value. A value of zero is the byte that ends a string wherever
/// the game copies one; only the strings that have such a tag themselves are known to be read past it.
fn wrong_tag(text: &str, own: &str) -> Option<String> {
    // A value may be written with spaces between its bytes.
    let value_of = |value: Option<&str>| value.and_then(from_hex);
    let own_has = |name: &str, bytes: &[u8]| {
        tokens(own).iter().any(|token| match token {
            Token::Tag { name: tag, value, .. } => *tag == name && value_of(*value).as_deref() == Some(bytes),
            Token::Char(_) => false,
        })
    };
    tokens(text).into_iter().find_map(|token| match token {
        Token::Tag { raw, name, value: None } if name.len() == 2 && u8::from_str_radix(name, 16).is_ok() => {
            Some(format!("has the tag {raw}, a byte alone, which none of the game's own text has: take it out"))
        }
        Token::Tag { raw, name, value: Some(value) }
            if from_hex(value).is_some_and(|bytes| bytes.contains(&0) && !own_has(name, &bytes)) =>
        {
            Some(format!("has {raw}, whose zero byte ends the string: take it out"))
        }
        _ => None,
    })
}

/// How many of the game's own characters a tag is taken to draw.
fn tag_characters(tag: &str) -> usize {
    match tag {
        "G" => 1,
        "GIVEN_NAME" | "FAMILY_NAME" | "SHORT_NAME" => 5,
        "SQUAD_NAME" => 6,
        _ => FILLED_IN.iter().find(|(name, _)| *name == tag).map_or(0, |(_, characters)| *characters),
    }
}

/// The changes of a section: the number of each string changed, and its new text.
type Changes = BTreeMap<u32, String>;
/// The same, encoded.
type Encoded = BTreeMap<u32, Vec<u8>>;

/// Move strings that are pointed at by 32-bit words of `image`, which is loaded at `base`: each of
/// `strings` is its new bytes, by its offset. Where they do not fit in the room the changed strings
/// had between them, the image grows at its end. Returns how many moved and the offsets of
/// those that found no place or that nothing points at.
fn move_strings(image: &mut Vec<u8>, base: u32, strings: &Encoded) -> (usize, Vec<u32>) {
    let mut words: HashMap<u32, Vec<usize>> = strings.keys().map(|offset| (*offset, Vec::new())).collect();
    for at in (0..image.len().saturating_sub(3)).step_by(4) {
        let offset = word(image, at).and_then(|address| address.checked_sub(base));
        if let Some(places) = offset.and_then(|offset| words.get_mut(&offset)) {
            places.push(at);
        }
    }
    // The game's own room for a string: its text, and the zeros that fill it up to the next one.
    let own = |offset: usize| {
        let end = offset + zero_ended(image, offset).map_or(0, |text| text.len() + 1);
        let empty = |to: usize| image.get(end..to).is_some_and(|fill| fill.iter().all(|byte| *byte == 0));
        let next = end.next_multiple_of(2 * STRING_ALIGNMENT);
        let near = end.next_multiple_of(STRING_ALIGNMENT);
        let full = if strings.contains_key(&(next as u32)) && empty(next) { next } else { near };
        if empty(full) { full - offset } else { end - offset }
    };
    let everywhere = 0..usize::MAX;
    let items: Vec<(usize, usize, usize, std::ops::Range<usize>)> = strings
        .iter()
        .map(|(offset, text)| {
            let offset = *offset as usize;
            let own = own(offset);
            let need = text.len() + 1;
            // A string nothing points at stays where it is.
            let may = if words[&(offset as u32)].is_empty() { offset..offset + 1 } else { everywhere.clone() };
            (offset, own, need, may)
        })
        .collect();
    let end = image.len();
    let (stretches, places, _) = share_room(&items, None);
    for stretch in stretches {
        image[stretch].fill(0);
    }
    let (mut moved, mut lost) = (0, Vec::new());
    for ((offset, text), place) in strings.iter().zip(places) {
        let place = match place {
            Some(place) => place,
            None if !words[offset].is_empty() => {
                if image.len() == end {
                    image.resize(end + AFTER_OVERLAY, 0);
                }
                let place = image.len();
                image.resize(place + text.len() + 1, 0);
                place
            }
            None => {
                lost.push(*offset);
                continue;
            }
        };
        image[place..place + text.len()].copy_from_slice(text);
        if place != *offset as usize {
            moved += 1;
            for at in &words[offset] {
                image[*at..at + 4].copy_from_slice(&(base + place as u32).to_le_bytes());
            }
        }
    }
    image.resize(image.len().next_multiple_of(BLOCK_ALIGNMENT), 0);
    (moved, lost)
}

/// A pack with some of its entries given new contents: the entries follow one another, each on a
/// multiple of 16, as they do in the game's own.
fn repacked(pack: &[u8], entries: &BTreeMap<usize, Vec<u8>>) -> Result<Vec<u8>> {
    let Some(ranges) = pack_entries(pack) else { return image_error("a pack is not laid out as expected") };
    let header = word(pack, 4).unwrap_or(0) as usize;
    let mut out = pack[..header].to_vec();
    for (index, range) in ranges.iter().enumerate() {
        let data = entries.get(&index).map_or(&pack[range.clone()], |data| &data[..]);
        let place = 8 + 8 * index;
        let start = (out.len() - header) as u32;
        out[place..place + 4].copy_from_slice(&start.to_le_bytes());
        let size = data.len().next_multiple_of(BLOCK_ALIGNMENT);
        out[place + 4..place + 8].copy_from_slice(&(size as u32).to_le_bytes());
        out.extend_from_slice(data);
        out.resize(out.len().next_multiple_of(BLOCK_ALIGNMENT), 0);
    }
    Ok(out)
}

/// A file of blocks with some of them changed: the file, the offset of each block and the file's
/// end, and the size each expands to.
struct Rebuilt {
    data: Vec<u8>,
    offsets: Vec<u32>,
    sizes: Vec<u32>,
}

/// Put `changed` blocks, expanded, among the others of a file, which keep their own bytes.
fn rebuilt_blocks(data: &[u8], offsets: &[u32], changed: &BTreeMap<usize, Vec<u8>>) -> Result<Rebuilt> {
    let own: Vec<&[u8]> = offsets
        .windows(2)
        .map(|pair| data.get(pair[0] as usize..pair[1] as usize))
        .collect::<Option<_>>()
        .ok_or_else(|| Error::Image("a file's blocks run past its end".into()))?;
    let blocks: Vec<(usize, &Vec<u8>)> = changed.iter().map(|(index, block)| (*index, block)).collect();
    let packed = in_parallel(&blocks, |(index, block)| {
        Ok((*index, lz_varint::compress(block, lz_varint::header(own[*index], 0)?.flags)))
    });
    let packed: BTreeMap<usize, Vec<u8>> = packed.into_iter().collect::<Result<_>>()?;
    let mut out = Rebuilt { data: Vec::with_capacity(data.len()), offsets: Vec::new(), sizes: Vec::new() };
    for (index, own) in own.iter().enumerate() {
        out.offsets.push(out.data.len() as u32);
        let block = packed.get(&index).map_or(*own, |block| &block[..]);
        out.sizes.push(lz_varint::header(block, 0)?.size as u32);
        out.data.extend_from_slice(block);
        out.data.resize(out.data.len().next_multiple_of(BLOCK_ALIGNMENT), 0);
    }
    out.offsets.push(out.data.len() as u32);
    Ok(out)
}

/// The program while it is being changed, by address.
struct Program {
    data: Vec<u8>,
}

impl Program {
    fn put(&mut self, address: u32, bytes: &[u8]) {
        let at = program_offset(address);
        self.data[at..at + bytes.len()].copy_from_slice(bytes);
    }

    /// Put a file's new offsets and sizes in each of the tables the program has of them.
    fn put_tables(&mut self, blocks: &Blocks, sizes: &[u32], old: &[u32], new: &Rebuilt) -> Result<()> {
        let bytes = |numbers: &[u32]| numbers.iter().flat_map(|number| number.to_le_bytes()).collect::<Vec<u8>>();
        let old_offsets = bytes(old);
        for table in std::iter::once(blocks.table).chain(blocks.again) {
            let at = program_offset(table);
            // The second table of a file need not have its end.
            let own = old_offsets.len() - 4;
            if self.data[at..at + own] != old_offsets[..own] {
                return image_error(format!("the program has no table of {} at {table:#x}", blocks.file));
            }
            let whole = self.data[at..at + old_offsets.len()] == old_offsets;
            let new_offsets = bytes(&new.offsets);
            self.put(table, if whole { &new_offsets } else { &new_offsets[..own] });
        }
        let old_sizes = bytes(sizes);
        for table in blocks.sizes {
            let at = program_offset(*table);
            if self.data[at..at + old_sizes.len()] != old_sizes {
                return image_error(format!("the program has no sizes of {} at {table:#x}", blocks.file));
            }
            self.put(*table, &bytes(&new.sizes));
        }
        Ok(())
    }

    /// Have the memory the game hands out start at `start`.
    fn move_heap(&mut self, start: u32) -> Result<()> {
        let high = (start.wrapping_add(0x8000) >> 16) as u16;
        let old_high = (OVERLAYS_END.wrapping_add(0x8000) >> 16) as u16;
        for (upper, lower) in HEAP_STARTS {
            for (place, old, new) in [(upper, old_high, high), (lower, OVERLAYS_END as u16, start as u16)] {
                if half(&self.data, program_offset(place)) != Some(old) {
                    return image_error(format!("the program does not say where its memory starts at {place:#x}"));
                }
                self.put(place, &new.to_le_bytes());
            }
        }
        if word(&self.data, program_offset(HEAP_START_WORD)) != Some(OVERLAYS_END) {
            return image_error("the program has no word for where its memory starts");
        }
        self.put(HEAP_START_WORD, &start.to_le_bytes());
        Ok(())
    }
}

/// The files a build changes: new contents, and bytes written over a file's own.
#[derive(Default)]
struct Files {
    whole: BTreeMap<&'static str, Vec<u8>>,
    patches: Vec<(&'static str, u64, Vec<u8>)>,
}

impl Files {
    /// Write the image: a file with new contents stays where it is if they fit in its sectors, and
    /// goes to the disc's empty part if they do not.
    fn write(mut self, disc: &Disc, output: &Path) -> Result<Vec<String>> {
        let list = disc.read_from(FILE_LIST, 0)?;
        let mut next = EMPTY_SECTORS.start;
        let mut placed = Vec::new();
        let mut moved = Vec::new();
        for (name, data) in self.whole {
            let own = ps2::sectors_for(disc.size(name)?);
            let need = ps2::sectors_for(data.len() as u64) as u32;
            let mut sector = disc.files[name].0;
            if u64::from(need) > own {
                sector = next;
                next += need;
                if next > EMPTY_SECTORS.end {
                    return text_error("the translation takes more of the disc than there is free");
                }
                moved.push(name.to_string());
            }
            // The game's own list has the name with its folder, each after two backslashes, and a version.
            let listed = format!("\\\\{};1", name.replace('/', "\\\\"));
            let entry = list
                .as_chunks::<FILE_ENTRY>()
                .0
                .iter()
                .position(|entry| field_text(&entry[..FILE_ENTRY_NAME]) == listed.as_bytes());
            match entry {
                Some(entry) => {
                    let place = [sector.to_le_bytes(), need.to_le_bytes()].concat();
                    self.patches.push((FILE_LIST, (entry * FILE_ENTRY + FILE_ENTRY_NAME) as u64, place));
                }
                None if name == PROGRAM => {}
                None => return image_error(format!("{FILE_LIST} does not list {name}")),
            }
            placed.push(Placed { name, sector, data });
        }
        ps2::write_image_with(disc, output, &self.patches, &placed, None)?;
        Ok(moved)
    }
}

/// Build the game with a pack's strings.
pub fn build(disc: &Disc, texts: &Script, output: &Path, options: &BuildOptions) -> Result<Built> {
    let looked_up = looked_up(disc)?;
    let strings = strings(disc)?;
    let own_text = |section: &str| {
        let (form, own) = strings.sections.get(section)?;
        Some(own.iter().map(|(number, data)| (*number, decode_as(data, *form, &looked_up))).collect())
    };
    let mut refusals = Refusals::default();
    let texts = without_withdrawn(texts, &program_file(disc)?, &looked_up, &mut refusals);
    let mut changes: BTreeMap<String, Changes> = BTreeMap::new();
    let mut count = 0;
    for (section, number, text) in changes_by_place(&texts, own_text)? {
        let own = strings.sections.get(&section).and_then(|(form, own)| Some((form, own.get(&number)?)));
        let own = own.map(|(form, data)| decode_as(data, *form, &looked_up)).unwrap_or_default();
        if let Some(why) = wrong_tag(&text, &own) {
            refusals.add(&string_name(&section, number), why);
            continue;
        }
        changes.entry(section).or_default().insert(number, text);
        count += 1;
    }
    if changes.is_empty() && refusals.0.is_empty() {
        ps2::write_image(disc, output, &[], None)?;
        return Ok(Built { summary: vec!["no string is changed: the image is the game's own".into()] });
    }

    // The letters.
    let mut used = BTreeSet::new();
    for text in changes.values().flat_map(BTreeMap::values) {
        let narrow = letters::narrow_in(text, &|char| in_font(char, &looked_up));
        used.extend(tokens(text).iter().filter_map(|token| match token {
            Token::Char(char) if *char != '\n' && narrow(*char) => Some(*char),
            _ => None,
        }));
    }
    if !used.is_empty() {
        // The names the player types are drawn with the same letters.
        used.extend(('A'..='Z').chain('a'..='z').chain([' ']));
    }
    let own_fonts;
    let sources = if options.fonts.is_empty() {
        own_fonts = Font::built_ins(FONTS);
        &own_fonts[..]
    } else {
        &options.fonts[..]
    };
    let sheet = font(disc)?;
    let line = CODES.get(&'＿').and_then(|code| glyph_of(*code, &looked_up));
    let Some(line) = line.and_then(|index| sheet.get(index * GLYPH_BYTES..(index + 1) * GLYPH_BYTES)) else {
        return image_error("the game's font has no underline");
    };
    let encoder = Encoder { letters: Letters::new(&used, sources, line)?, looked_up: &looked_up };

    let units = unit_names(&lz_varint::decompress(&disc.read_from(DATA_LISTS, 0)?, 0)?.0);
    let mut work = Work {
        disc,
        encoder: &encoder,
        strings: &strings,
        wrap: options.wrap,
        refusals,
        elsewhere: Elsewhere::new(own_saved_names(&strings, &units)),
        files: Files::default(),
        program: Program { data: program_file(disc)?.to_vec() },
        cells: Vec::new(),
        overlays_end: OVERLAYS_END,
        moved: 0,
    };
    work.stages(&changes)?;
    work.battle(&changes)?;
    work.data_lists(&changes)?;
    work.program_strings(&changes)?;
    work.library(&changes)?;
    work.nisvdata(&changes)?;
    work.hsfc(&changes)?;
    work.prologue(&changes)?;
    work.places(&changes)?;
    work.terrain(&changes)?;
    work.draw_cells(&sheet)?;
    let Work { refusals, elsewhere, mut files, mut program, overlays_end, moved, .. } = work;
    refusals.check()?;

    // The program's new part.
    let base = overlays_end.next_multiple_of(0x100);
    let kept = elsewhere.count();
    let added = letters::added(&encoder.letters, &elsewhere.texts(), &QUOTES, base)?;
    for (address, bytes) in &added.patches {
        program.put(*address, bytes);
    }
    let start = (base + added.data.len() as u32).next_multiple_of(0x100);
    let taken = memory_taken(start)?;
    program.move_heap(start)?;
    ps2::add_part(&mut program.data, UNUSED_PART, base, &added.data)?;
    files.whole.insert(PROGRAM, program.data);
    let moved_files = files.write(disc, output)?;

    let mut summary = vec![format!("{count} strings changed")];
    if !encoder.letters.is_empty() {
        summary.push(format!("{} narrow letters drawn", encoder.letters.glyph_count()));
    }
    if moved + kept > 0 {
        summary.push(format!(
            "{moved} longer strings moved within their file, and {kept} kept in the {} bytes added to the program",
            added.data.len()
        ));
    }
    summary.push(format!("{taken} bytes of the game's working memory taken, of the {MAX_HEAP_RISE} a build may take"));
    if !moved_files.is_empty() {
        summary.push(format!("moved to an empty part of the disc: {}", moved_files.join(", ")));
    }
    Ok(Built { summary })
}

/// The pack's strings without those that versions of ventris that could only extract this game had in its
/// script, and that are not for a translation: they may be there as the game has them, and a copy of a name
/// as the pack translates that name. Any other change of them is refused.
fn without_withdrawn(
    texts: &Script,
    program: &[u8],
    looked_up: &HashMap<u16, usize>,
    refusals: &mut Refusals,
) -> Script {
    let mut texts = texts.clone();
    let library = texts.get(HEROES_SECTION).cloned().unwrap_or_default();
    let Some(strings) = texts.get_mut(PROGRAM_SECTION) else { return texts };
    let withdrawn: Vec<u32> = strings.keys().copied().filter(|number| is_working(*number)).collect();
    for number in withdrawn {
        let text = strings.remove(&number).unwrap_or_default();
        let own = zero_ended(program, number as usize).map(|own| decode(own, Breaks::Byte, looked_up));
        if own.is_some_and(|own| own == text) {
            continue;
        }
        let name = string_name(PROGRAM_SECTION, number);
        // The string it is a copy of, and the pack's text of that one.
        let hero = HEROES.iter().find(|(_, copy, _)| *copy == number);
        let same = SAME_STRINGS.iter().find(|(_, copies)| copies.contains(&number));
        let first = match (hero, same) {
            (Some((hero, _, _)), _) => Some((string_name(HEROES_SECTION, *hero), library.get(hero))),
            (None, Some((first, _))) => Some((string_name(PROGRAM_SECTION, *first), strings.get(first))),
            (None, None) => None,
        };
        match first {
            Some((_, Some(first))) if *first == text => {}
            Some((first, _)) => refusals.add(
                &name,
                format!("is a copy of {first}, whose text a build gives to all of them: take it out of the pack"),
            ),
            None => refusals.add(&name, "is not for a translation, as the game works with it: take it out of the pack"),
        }
    }
    if strings.is_empty() {
        texts.remove(PROGRAM_SECTION);
    }
    texts
}

/// How many bytes a build takes from the memory the game hands out when it has it start at `start`,
/// or a refusal if they are more than the game can spare.
pub fn memory_taken(start: u32) -> Result<u32> {
    let taken = start - OVERLAYS_END;
    match taken.checked_sub(MAX_HEAP_RISE) {
        None | Some(0) => Ok(taken),
        Some(over) => text_error(format!(
            "the translation takes {taken} bytes of the game's working memory, {over} more than the {MAX_HEAP_RISE} \
             it can spare: shorten strings of the menus, the lists and the summaries that are longer than the game's own"
        )),
    }
}

/// A build under way: what each body of text adds to.
struct Work<'a> {
    disc: &'a Disc,
    encoder: &'a Encoder<'a>,
    strings: &'a Strings,
    wrap: bool,
    refusals: Refusals,
    elsewhere: Elsewhere,
    files: Files,
    program: Program,
    /// The marks that are drawn in a cell of the font, by the order of `FREE_CODES`.
    cells: Vec<String>,
    /// The end of the memory the largest overlay takes.
    overlays_end: u32,
    moved: usize,
}

/// Whether the first of a text's lines names who says the rest, going by what opens the second.
fn names_speaker(text: &str, quotes: &[char]) -> bool {
    text.split('\n').nth(1).is_some_and(|line| line.starts_with(quotes))
}

/// The glossary terms a line links to, each between `《` and `》`.
fn links(text: &str) -> Vec<&str> {
    text.split('《').skip(1).filter_map(|rest| rest.split_once('》')).map(|(term, _)| term).collect()
}

impl Work<'_> {
    /// Encode a string, or say why it cannot be.
    fn encoded(&mut self, name: &str, text: &str, breaks: Breaks) -> Option<Vec<u8>> {
        match self.encoder.encode(text, breaks) {
            Ok(data) => Some(data),
            Err(error) => {
                self.refusals.add(name, format!("cannot be written: {error}"));
                None
            }
        }
    }

    /// The game's own bytes of a string.
    fn own(&self, section: &str, number: u32) -> &[u8] {
        self.strings.sections.get(section).and_then(|(_, strings)| strings.get(&number)).map_or(&[], |data| data)
    }

    fn stages(&mut self, changes: &BTreeMap<String, Changes>) -> Result<()> {
        let overlays = overlays(self.disc)?;
        let squads = self.map_squads(changes);
        // For each overlay, the strings that are pointed at, and those in fields: where one is, the
        // size of the game's own, and the new text.
        type Fields = Vec<(usize, usize, Vec<u8>)>;
        let mut encoded: BTreeMap<usize, (Encoded, Fields)> = BTreeMap::new();
        for (index, overlay) in overlays.iter().enumerate() {
            let info = format!("{}{INFO}", overlay.name);
            let mut found = Encoded::new();
            let boxes = if changes.contains_key(&overlay.name) { dialogue_boxes(overlay) } else { HashMap::new() };
            let kinds = match changes.contains_key(&info) {
                true if overlay.name == FLOW => flow_info(overlay, self.encoder.looked_up).1,
                true => stage_strings(overlay, self.encoder.looked_up).kinds,
                false => HashMap::new(),
            };
            for (section, lines) in [(&overlay.name, true), (&info, false)] {
                for (number, text) in changes.get(section).into_iter().flatten() {
                    let name = string_name(section, *number);
                    let text = match if lines {
                        self.dialogue(section, *number, text, boxes.get(number).unwrap_or(&&MAP))
                    } else {
                        self.stage_info(&info, *number, text, kinds.get(number))
                    } {
                        Ok(text) => text,
                        Err(why) => {
                            self.refusals.add(&name, why);
                            continue;
                        }
                    };
                    let Some(data) = self.encoded(&name, &text, Breaks::Byte) else { continue };
                    if lines && data.len() > DIALOGUE_BYTES {
                        let taken = data.len();
                        self.refusals.add(
                            &name,
                            format!("takes {taken} bytes, and the game has room for {DIALOGUE_BYTES}: shorten it"),
                        );
                    }
                    if !lines && kinds.get(number) == Some(&Info::Squad) && data.len() > SQUAD_BYTES {
                        self.refusals.add(&name, too_long(data.len(), SQUAD_BYTES));
                    }
                    found.insert(*number, data);
                }
            }
            self.check_links(overlay, changes.get(&overlay.name), changes.get(&info));
            let mut fields = Vec::new();
            if !squads.is_empty() {
                let known = |at: usize, size: usize| squads.get(&overlay.image[at..at + size]);
                for (at, size) in squad_fields(overlay, self.encoder.looked_up) {
                    fields.extend(known(at, size).map(|name| (at, size, name.clone())));
                }
                for offset in pointed_squads(overlay) {
                    let info = self.strings.sections.get(&info).is_some_and(|(_, own)| own.contains_key(&offset));
                    let name = zero_ended(&overlay.image, offset as usize).and_then(|own| squads.get(own));
                    if let Some(name) = name.filter(|_| !info) {
                        found.insert(offset, name.clone());
                    }
                }
            }
            if overlay.name == FLOW {
                fields.extend(self.chart_title(&mut found));
            }
            for (at, size) in adverts(overlay, self.encoder.looked_up) {
                // It is in the market's own record.
                let Some(text) = found.remove(&(at as u32)) else { continue };
                if text.len() >= ADVERT_BYTES {
                    let name = string_name(&info, at as u32);
                    let (taken, room) = (text.len(), ADVERT_BYTES - 1);
                    self.refusals.add(&name, too_long(taken, room));
                    continue;
                }
                fields.push((at, size, text));
            }
            if !found.is_empty() || !fields.is_empty() {
                encoded.insert(index, (found, fields));
            }
        }
        if encoded.is_empty() {
            return Ok(());
        }
        let data = self.disc.read_from(STAGES, 0)?;
        let offsets = stage_offsets(self.disc)?;
        let mut blocks = BTreeMap::new();
        for (index, (strings, fields)) in &encoded {
            let overlay = &overlays[*index];
            let mut image = overlay.image.clone();
            for (at, own, text) in fields {
                put_field(&mut image[*at..at + text.len().max(*own)], text);
            }
            let (moved, lost) = move_strings(&mut image, STAGE_BASE, strings);
            self.moved += moved;
            for offset in lost {
                let name =
                    match self.strings.sections.get(&overlay.name).is_some_and(|(_, own)| own.contains_key(&offset)) {
                        true => string_name(&overlay.name, offset),
                        false => string_name(&format!("{}{INFO}", overlay.name), offset),
                    };
                self.refusals.add(&name, "cannot be moved, and is longer than the game's own: shorten it");
            }
            self.overlays_end = self.overlays_end.max(STAGE_BASE + (image.len() + AFTER_OVERLAY) as u32);
            let block = lz_varint::decompress(&data[offsets[*index] as usize..], 0)?.0;
            let block = repacked(&block, &BTreeMap::from([(0, image)]))?;
            if block.len() > STAGE_ROOM {
                return text_error(format!(
                    "{} takes {} bytes with its text, and the game has room for {STAGE_ROOM}: shorten its strings",
                    overlay.name,
                    block.len()
                ));
            }
            blocks.insert(*index, block);
        }
        let rebuilt = rebuilt_blocks(&data, &offsets, &blocks)?;
        let bounds = self.disc.read_from(STAGE_TABLE_BOUNDS, 0)?;
        let table = word(&bounds, 4 * STAGE_TABLE_SEGMENT).unwrap_or(0);
        let bytes = rebuilt.offsets.iter().flat_map(|offset| offset.to_le_bytes()).collect();
        self.files.patches.push((STAGE_TABLE_FILE, u64::from(table), bytes));
        self.files.whole.insert(STAGES, rebuilt.data);
        Ok(())
    }

    /// A caption, a condition or a description of a stage as the screen it is on shows it.
    fn stage_info(
        &self,
        section: &str,
        number: u32,
        text: &str,
        kind: Option<&Info>,
    ) -> std::result::Result<String, String> {
        let own = self.encoder.decoded(self.own(section, number)).split('\n').count();
        let (size, width, most, what) = match kind {
            None | Some(Info::Squad) => return Ok(text.to_string()),
            Some(Info::Caption) => (CAPTION_SIZE, CAPTION_WIDTH, own, "the caption"),
            Some(Info::Condition) => (CONDITION_SIZE, CONDITION_WIDTH, CONDITION_LINES, "the list of conditions"),
            Some(Info::Point) => (CONDITION_SIZE, POINT_WIDTH, CONDITION_LINES, "the condition of the SR point"),
            Some(Info::Synopsis) => (SYNOPSIS_SIZE, SYNOPSIS_WIDTH, SYNOPSIS_LINES, "the synopsis"),
            Some(Info::Description) => (SCENE.size, SCENE_WIDTH, usize::MAX, "the glossary"),
        };
        // The game's own synopses end with empty lines, which the box has no need to show.
        self.encoder.fitted(text.trim_end_matches('\n'), size, width, most, self.wrap, what)
    }

    /// What the scenario chart writes around a stage's number and name, taken out of `found`: where each
    /// is, the size of its field, and its bytes. The game writes the digits of the number at a fixed
    /// place, so the text before them always takes the two bytes of the game's own.
    fn chart_title(&mut self, found: &mut Encoded) -> Vec<(usize, usize, Vec<u8>)> {
        let mut fields = Vec::new();
        for (offset, room) in CHART_TITLE {
            let Some(text) = found.remove(&offset) else { continue };
            let name = string_name(&format!("{FLOW}{INFO}"), offset);
            let digits = self.encoded(&name, CHART_DIGITS, Breaks::Byte).unwrap_or_default();
            let data = match text.strip_suffix(digits.as_slice()) {
                Some(before) if offset == CHART_NUMBER => {
                    self.elsewhere.exactly_two(before.to_vec()).map(|before| [before, digits].concat())
                }
                None if offset == CHART_NUMBER => {
                    let why = format!("must end with {CHART_DIGITS}, which the game replaces by the stage's number");
                    self.refusals.add(&name, why);
                    continue;
                }
                _ => self.elsewhere.fit(text, room),
            };
            match data {
                Some(data) => fields.push((offset as usize, room, data)),
                None => self.refusals.add(&name, "cannot be kept elsewhere: too many short texts are already"),
            }
        }
        fields
    }

    /// The new names of the squads on the stages' maps, by the game's own.
    fn map_squads(&mut self, changes: &BTreeMap<String, Changes>) -> HashMap<Vec<u8>, Vec<u8>> {
        let mut names = HashMap::new();
        for (number, text) in changes.get(MAP_SQUADS_SECTION).into_iter().flatten() {
            let name = string_name(MAP_SQUADS_SECTION, *number);
            let Some(data) = self.encoded(&name, text, Breaks::Byte) else { continue };
            let data = self.elsewhere.fit_saved(Saved::MapSquad(*number as usize), data, SQUAD_BYTES);
            names.insert(self.own(MAP_SQUADS_SECTION, *number).to_vec(), data);
        }
        names
    }

    /// A line of a stage as the dialogue box shows it.
    fn dialogue(
        &self,
        section: &str,
        number: u32,
        text: &str,
        place: &DialogueBox,
    ) -> std::result::Result<String, String> {
        // The speaker's name too, which is not fitted.
        one_size(text)?;
        let own = decode(self.own(section, number), Breaks::Byte, self.encoder.looked_up);
        let own_lines = own.split('\n').count();
        let lines = text.split('\n').count();
        if place.answers && lines != own_lines {
            return Err(format!(
                "has {lines} lines, and must have the {own_lines} of the game's own, whose last are the answers"
            ));
        }
        let most = own_lines.max(DIALOGUE_LINES);
        let fitted = |text: &str, most: usize| {
            if place.answers && self.encoder.width(text, place.size) > place.width {
                return Err(format!("has a line wider than {}, {} pixels: shorten it", place.name, place.width));
            }
            self.encoder.fitted(text, place.size, place.width, most, self.wrap, place.name)
        };
        if !names_speaker(&own, &OWN_QUOTES) {
            return fitted(text, most);
        }
        // The speaker's name keeps a line of its own, and what is said must open with a quote.
        let Some((speaker, said)) = text.split_once('\n') else {
            return Err("has one line, and its first line is the speaker's name: put what is said on the next".into());
        };
        if !said.starts_with(OWN_QUOTES) && !said.starts_with(QUOTES) {
            return Err(format!(
                "names a speaker on its first line, which the game knows by the second starting with a quote or a \
                 parenthesis; this one starts with {}",
                quoted(&said.chars().take(8).collect::<String>())
            ));
        }
        Ok(format!("{speaker}\n{}", fitted(said, most - 1).map_err(|why| format!("{why} (after the speaker's name)"))?))
    }

    /// The game finds the glossary entry a link leads to by its term, so the two must be the same: in the
    /// lines the pack changes, and in the others that link to a term it changes.
    fn check_links(&mut self, overlay: &Overlay, lines: Option<&Changes>, info: Option<&Changes>) {
        if lines.is_none() && info.is_none() {
            return;
        }
        let looked_up = self.encoder.looked_up;
        let info_section = format!("{}{INFO}", overlay.name);
        let own_term =
            |offset: u32| decode(zero_ended(&overlay.image, offset as usize).unwrap_or(&[]), Breaks::Byte, looked_up);
        let changed_term = |offset: &u32| info.and_then(|info| info.get(offset));
        for (number, terms) in link_terms(overlay) {
            let changed = lines.and_then(|lines| lines.get(&number));
            if changed.is_none() && !terms.iter().any(|term| changed_term(term).is_some()) {
                continue;
            }
            let own = decode(self.own(&overlay.name, number), Breaks::Byte, looked_up);
            let own_links = links(&own);
            let own_terms: Vec<String> = terms.iter().map(|term| own_term(*term)).collect();
            let current: Vec<String> =
                terms.iter().zip(&own_terms).map(|(term, own)| changed_term(term).unwrap_or(own).clone()).collect();
            // In a line the pack leaves as it is, the links that find their term in the game itself.
            let wanted: Vec<&str> = match changed {
                Some(_) if own_links.is_empty() => continue,
                Some(text) => links(text),
                None => own_links.into_iter().filter(|link| own_terms.iter().any(|term| term == link)).collect(),
            };
            for link in wanted.iter().filter(|link| !current.iter().any(|term| term == *link)) {
                let terms: Vec<String> = current
                    .iter()
                    .zip(&terms)
                    .map(|(text, offset)| format!("{} ({})", quoted(text), string_name(&info_section, *offset)))
                    .collect();
                let still = if changed.is_none() { "is not in the pack and still " } else { "" };
                self.refusals.add(
                    &string_name(&overlay.name, number),
                    format!(
                        "{still}links to {}, which must be written as the glossary entry's term is: {}",
                        quoted(link),
                        terms.join(", ")
                    ),
                );
            }
        }
    }

    fn battle(&mut self, changes: &BTreeMap<String, Changes>) -> Result<()> {
        let mut encoded: BTreeMap<usize, Encoded> = BTreeMap::new();
        for (section, strings) in changes.iter().filter(|(section, _)| is_battle(section)) {
            let index = section[BATTLE_PREFIX.len()..].parse().unwrap_or(0);
            for (number, text) in strings {
                let name = string_name(section, *number);
                let what = "the battle band";
                let text =
                    match self.encoder.fitted(text, BATTLE_SIZE, BATTLE_WIDTH, BATTLE_TEXT_LINES, self.wrap, what) {
                        Ok(text) => text,
                        Err(why) => {
                            self.refusals.add(&name, why);
                            continue;
                        }
                    };
                let Some(data) = self.encoded(&name, &text, Breaks::Escaped) else { continue };
                if data.len() >= letters::BATTLE_BUFFER {
                    self.refusals.add(
                        &name,
                        format!("takes {} bytes, and there is room for {}", data.len(), letters::BATTLE_BUFFER - 1),
                    );
                }
                encoded.entry(index).or_default().insert(*number, data);
            }
        }
        if encoded.is_empty() {
            return Ok(());
        }
        let data = self.disc.read_from(BATTLE_LINES, 0)?;
        let table = self.disc.read_from(BATTLE_SEGMENTS, 0)?;
        let offsets: Vec<usize> =
            table.as_chunks::<4>().0.iter().map(|bytes| u32::from_le_bytes(*bytes) as usize).collect();
        let mut out = Vec::with_capacity(data.len());
        let mut new_table = Vec::with_capacity(table.len());
        for (index, start) in offsets.iter().enumerate() {
            new_table.extend_from_slice(&(out.len() as u32).to_le_bytes());
            let segment = &data[*start..offsets.get(index + 1).copied().unwrap_or(data.len())];
            match encoded.get(&index) {
                Some(strings) => {
                    let (segment, moved) = rebuilt_battle(segment, strings)?;
                    self.moved += moved;
                    out.extend(segment);
                }
                None => out.extend_from_slice(segment),
            }
        }
        self.files.patches.push((BATTLE_SEGMENTS, 0, new_table));
        self.files.whole.insert(BATTLE_LINES, out);
        Ok(())
    }

    fn data_lists(&mut self, changes: &BTreeMap<String, Changes>) -> Result<()> {
        if !changes.contains_key(DATA_LISTS_SECTION) && !changes.contains_key(PILOTS_SECTION) {
            return Ok(());
        }
        let packed = self.disc.read_from(DATA_LISTS, 0)?;
        let mut lists = lz_varint::decompress(&packed, 0)?.0;
        for (number, text) in changes.get(PILOTS_SECTION).into_iter().flatten() {
            let name = string_name(PILOTS_SECTION, *number);
            let field = PILOT_NAMES[(number % PILOT_STRIDE) as usize].clone();
            let Some(data) = self.encoded(&name, text, Breaks::Byte) else { continue };
            let pilot = (number / PILOT_STRIDE) as usize;
            let data = match number % PILOT_STRIDE {
                0 => Some(self.elsewhere.fit_saved(Saved::Pilot(pilot), data, PILOT_IN_SQUAD)),
                _ => self.fit(&name, data, field.len() - 1),
            };
            let Some(data) = data else { continue };
            let record = PILOTS.start + pilot * PILOT_RECORD;
            put_field(&mut lists[record + field.start..record + field.end], &data);
        }
        let units = unit_names(&lists);
        for (number, text) in changes.get(DATA_LISTS_SECTION).into_iter().flatten() {
            let name = string_name(DATA_LISTS_SECTION, *number);
            let Some(data) = self.encoded(&name, text, Breaks::Byte) else { continue };
            let own = self.own(DATA_LISTS_SECTION, *number).len();
            let data = match units.get(number) {
                Some(unit) => Some(self.elsewhere.fit_saved(Saved::Unit(*unit), data, own.min(UNIT_IN_SQUAD))),
                None => self.fit(&name, data, own),
            };
            let Some(data) = data else { continue };
            put_field(&mut lists[*number as usize..][..own], &data);
        }
        self.files.whole.insert(DATA_LISTS, lz_varint::compress(&lists, lz_varint::header(&packed, 0)?.flags));
        Ok(())
    }

    /// What goes in a field for `room` bytes, or why nothing can.
    fn fit(&mut self, name: &str, data: Vec<u8>, room: usize) -> Option<Vec<u8>> {
        let taken = data.len();
        let fitted = self.elsewhere.fit(data, room);
        if fitted.is_none() {
            self.refusals.add(name, too_long(taken, room));
        }
        fitted
    }

    fn program_strings(&mut self, changes: &BTreeMap<String, Changes>) -> Result<()> {
        let own = changes.get(PROGRAM_SECTION).into_iter().flatten().map(|(number, text)| (*number, text.clone()));
        let mut texts: Changes = own.collect();
        self.card_messages(&mut texts);
        let own_strings = self.strings.sections.get(PROGRAM_SECTION).map(|(_, own)| own).into_iter().flatten();
        let own_texts = own_strings.map(|(number, data)| (*number, self.encoder.decoded(data)));
        let rows = own_texts.filter(|(number, own)| RATED_ROWS.contains(number) || RATINGS.contains(&own.as_str()));
        let rows: Changes = rows.collect();
        if !self.encoder.letters.is_empty() {
            // A letter of the game's own is drawn narrow, and these have to stay as wide as they were.
            for (number, own) in &rows {
                texts.entry(*number).or_insert_with(|| own.clone());
            }
        }
        for (number, text) in &texts {
            let name = string_name(PROGRAM_SECTION, *number);
            if CARD_TITLES.contains(number) {
                match card_title(text) {
                    Ok(data) => self.put_string(*number, &data, CARD_TITLE_BYTES),
                    Err(why) => self.refusals.add(&name, why),
                }
                continue;
            }
            // The brackets may be narrow ones: the game's own are put there.
            let blanks_kept = [BLANKS_END, "(　　　)"].iter().find_map(|end| text.strip_suffix(end));
            let text = &match blanks_kept.filter(|_| OVER_BLANKS.contains(number)) {
                Some(before) => format!("{before}{BLANKS_END}"),
                None if OVER_BLANKS.contains(number) => {
                    let why =
                        format!("must end with three wide blanks in brackets, {BLANKS_END}: the game draws there");
                    self.refusals.add(&name, why);
                    continue;
                }
                None => text.clone(),
            };
            let Some(data) = self.encoded(&name, text, Breaks::Byte) else { continue };
            let own = self.own(PROGRAM_SECTION, *number).len();
            // The heroes' names, which the game compares with others that are the same. A saved game
            // keeps them, so they are never kept elsewhere.
            if let Some((_, copies)) = SAME_STRINGS.iter().find(|(first, _)| first == number) {
                let room = (own + 1).next_multiple_of(PROGRAM_ALIGNMENT as usize).min(HERO_NAME + 1) - 1;
                let taken = data.len();
                if taken > room {
                    self.refusals.add(&name, too_long(taken, room));
                    continue;
                }
                copies.iter().chain([number]).for_each(|copy| self.put_string(*copy, &data, room));
                continue;
            }
            if let Some(part) = SQUAD_NAME_PARTS.iter().position(|part| part == number) {
                // One of a single character has zeros after it, up to the next multiple of 8.
                let room = own.max(3);
                let data = self.elsewhere.fit_saved(Saved::Part(part), data, room);
                self.put_string(*number, &data, room);
                continue;
            }
            if TWO_BYTE_STRINGS.contains(number) {
                match self.elsewhere.exactly_two(data) {
                    Some(data) => self.put_string(*number, &data, own),
                    None => self.refusals.add(&name, "cannot be kept elsewhere: too many short texts are already"),
                }
                continue;
            }
            if let Some(places) = MADE_IN_CODE.iter().find(|places| places[0] == *number) {
                // The first two characters are stored as one word: a pointer, and the zero that ends it.
                let Some(mut data) = self.fit(&name, data, 3) else { continue };
                data.resize(4, 0);
                for (place, bytes) in places.iter().zip(data.as_chunks::<2>().0) {
                    self.program.data[*place as usize..][..2].copy_from_slice(bytes);
                }
                continue;
            }
            let fitted = if let Some((_, places)) = COUNTED_STRINGS.iter().find(|(counted, _)| counted == number) {
                self.around_digits(&name, text, *number, places)
            } else if SPIRIT_MARKS.contains(number) || *number == TERRAIN_MARKS || rows.contains_key(number) {
                self.marks(&name, text, *number)
            } else if *number == NUMBER_AND_TERRAIN {
                self.number_and_terrain(&name, text, *number)
            } else {
                self.fit(&name, data, own)
            };
            if let Some(data) = fitted {
                self.put_string(*number, &data, own);
            }
        }
        for (number, text) in changes.get(MESSAGES_SECTION).into_iter().flatten() {
            let name = string_name(MESSAGES_SECTION, *number);
            let Some(data) = self.encoded(&name, text, Breaks::Byte) else { continue };
            let own = self.own(MESSAGES_SECTION, *number).to_vec();
            let values = |data: &[u8]| {
                let values = pieces(data, Breaks::Byte).into_iter().filter_map(|piece| match piece {
                    Piece::Value(value) => Some(String::from_utf8_lossy(value).into_owned()),
                    _ => None,
                });
                values.collect::<Vec<String>>()
            };
            let (own_values, new_values) = (values(&own), values(&data));
            if own_values != new_values {
                let tags: Vec<String> = own_values.iter().map(|value| format!("{{{value}}}")).collect();
                self.refusals.add(
                    &name,
                    format!("must have the game's own values, in the order it gives them: {}", tags.join(" ")),
                );
                continue;
            }
            match self.elsewhere.fit_around_values(&data, own.len()) {
                Some(data) => self.put_string(*number, &data, own.len()),
                None => self.refusals.add(
                    &name,
                    format!(
                        "has too many parts for its room of {} bytes: put its words on fewer sides of the values",
                        own.len()
                    ),
                ),
            }
        }
        Ok(())
    }

    /// A string with digits the game adds a number to where they are: each stays in its place, and
    /// what is between them takes the bytes of the game's own.
    fn around_digits(&mut self, name: &str, text: &str, number: u32, places: &[usize]) -> Option<Vec<u8>> {
        let own = self.own(PROGRAM_SECTION, number).to_vec();
        let digits: Vec<&[u8]> = places.iter().map(|place| &own[*place..place + 2]).collect();
        let digit = |char: char| match char {
            '0'..='9' => char::from_u32(char as u32 + WIDE_DIGITS),
            '０'..='９' => Some(char),
            _ => None,
        };
        let given: String = text.chars().filter_map(digit).collect();
        let wanted = self.encoder.decoded(&digits.concat());
        if given != wanted {
            let why =
                format!("must have the digits {wanted} of the game's own, which it counts on from, and no others");
            self.refusals.add(name, why);
            return None;
        }
        let mut out = Vec::new();
        for (index, between) in text.split(|char| digit(char).is_some()).enumerate() {
            let bytes = self.encoded(name, between, Breaks::Byte)?;
            let taken = bytes.len();
            let room = places.get(index).copied().unwrap_or(own.len()) - out.len();
            let fitted = match digits.get(index) {
                Some(_) => self.elsewhere.exactly(bytes, room),
                None => self.elsewhere.fit(bytes, room),
            };
            let Some(fitted) = fitted else {
                let what = quoted(between);
                self.refusals
                    .add(name, format!("has {what} beside a digit, {taken} bytes where there is room for {room}"));
                return None;
            };
            out.extend(fitted);
            out.extend(digits.get(index).copied().unwrap_or_default());
        }
        Some(out)
    }

    /// A row of marks, each of which takes the two bytes of one of the game's own characters, and whose
    /// blanks stay where they are. In a translation the marks are apart by spaces, unless each is a
    /// single character.
    fn marks(&mut self, name: &str, text: &str, number: u32) -> Option<Vec<u8>> {
        let own = self.encoder.decoded(self.own(PROGRAM_SECTION, number));
        let is_mark = |char: &char| *char != BLANK;
        let wanted: Vec<usize> = own.split('\n').map(|line| line.chars().filter(is_mark).count()).collect();
        let lines: Vec<Vec<String>> = text
            .split('\n')
            .map(|line| match line.contains(char::is_whitespace) {
                true => line.split_whitespace().map(String::from).collect(),
                false => line.chars().map(String::from).collect(),
            })
            .collect();
        let given: Vec<usize> = lines.iter().map(Vec::len).collect();
        if given != wanted {
            let count = |counts: &[usize]| counts.iter().map(usize::to_string).collect::<Vec<_>>().join(" + ");
            let (wanted, given) = (count(&wanted), count(&given));
            let why = format!("must have {wanted} marks, with a space between them, and has {given}");
            self.refusals.add(name, why);
            return None;
        }
        let mut out = Vec::new();
        for (index, (line, own)) in lines.iter().zip(own.split('\n')).enumerate() {
            if index > 0 {
                out.push(LINE);
            }
            let mut marks = line.iter();
            for char in own.chars() {
                let Some(mark) = Some(char).filter(is_mark).and_then(|_| marks.next()) else {
                    out.extend(self.encoded(name, &char.to_string(), Breaks::Byte)?);
                    continue;
                };
                let ascii = |char: char| char::from_u32((char as u32).wrapping_sub(WIDE_DIGITS)).filter(char::is_ascii);
                let mark: String = mark.chars().map(|char| ascii(char).unwrap_or(char)).collect();
                let bytes = self.encoded(name, &mark, Breaks::Byte)?;
                let narrow = mark.chars().all(|char| self.encoder.letters.byte(char).is_some());
                let fitted = if narrow && number != TERRAIN_MARKS {
                    self.cell(name, &mark)?.to_be_bytes().to_vec()
                } else {
                    let fitted = self.elsewhere.exactly_two(bytes);
                    if fitted.is_none() {
                        self.refusals.add(name, "cannot be kept elsewhere: too many short texts are already");
                    }
                    fitted?
                };
                out.extend(fitted);
            }
        }
        Some(out)
    }

    /// The code of the font's cell that a mark is drawn in.
    fn cell(&mut self, name: &str, mark: &str) -> Option<u16> {
        let index = self.cells.iter().position(|known| known == mark).unwrap_or(self.cells.len());
        let Some(code) = FREE_CODES.into_iter().flatten().nth(index) else {
            let most = FREE_CODES.into_iter().flatten().count();
            self.refusals
                .add(name, format!("has more marks than the font has room for, which is {most} different ones"));
            return None;
        };
        if self.encoder.letters.cell(mark).is_none() {
            let why = format!("has the mark {}, wider than one of the game's own characters: shorten it", quoted(mark));
            self.refusals.add(name, why);
            return None;
        }
        if index == self.cells.len() {
            self.cells.push(mark.to_string());
        }
        Some(code)
    }

    /// Put the glyphs of the marks into the game's font, `sheet`.
    fn draw_cells(&mut self, sheet: &[u8]) -> Result<()> {
        if self.cells.is_empty() {
            return Ok(());
        }
        let mut sheet = sheet.to_vec();
        for (mark, code) in self.cells.iter().zip(FREE_CODES.into_iter().flatten()) {
            if let (Some(glyph), Some(at)) = (self.encoder.letters.cell(mark), glyph_of(code, self.encoder.looked_up)) {
                sheet[at * GLYPH_BYTES..][..GLYPH_BYTES].copy_from_slice(&glyph);
            }
        }
        self.put_blocks(&FONT_FILE, &BTreeMap::from([(FONT_SEGMENT, sheet)]))
    }

    /// The string of a unit's number and terrain: what is before the number, the number's blanks, and
    /// the one character after them. The game puts the rest there itself.
    fn number_and_terrain(&mut self, name: &str, text: &str, number: u32) -> Option<Vec<u8>> {
        let blanks = BLANK.to_string().repeat(2);
        let parts = text.split_once(&blanks).and_then(|(before, after)| Some((before, after.chars().next()?)));
        let Some((before, after)) = parts else {
            self.refusals.add(name, "must have the two wide blanks of the game's own, and a character after them");
            return None;
        };
        let mut out = Vec::new();
        for part in [before, &blanks, &after.to_string()] {
            let bytes = self.encoded(name, part, Breaks::Byte)?;
            let fitted = if part == blanks { Some(bytes) } else { self.elsewhere.exactly_two(bytes) };
            if fitted.is_none() {
                self.refusals.add(name, "cannot be kept elsewhere: too many short texts are already");
            }
            out.extend(fitted?);
        }
        out.extend_from_slice(self.own(PROGRAM_SECTION, number).get(out.len()..)?);
        Some(out)
    }

    /// When it starts, the game writes how much room a save takes over the nines of some messages,
    /// where it finds the first. They may be kept elsewhere now, so what it writes is put there here.
    fn card_messages(&mut self, texts: &mut Changes) {
        if !CARD_MESSAGES.iter().any(|(number, _)| texts.contains_key(number)) {
            return;
        }
        for (number, size) in CARD_MESSAGES {
            let own = || self.encoder.decoded(self.own(PROGRAM_SECTION, number));
            let text = texts.remove(&number).unwrap_or_else(own);
            let wide: String = size.chars().filter_map(|digit| char::from_u32(digit as u32 + WIDE_DIGITS)).collect();
            let nines = "9".repeat(size.len());
            texts.insert(number, text.replace(&"９".repeat(size.len()), &wide).replace(&nines, size));
        }
        for address in CARD_MESSAGE_WRITES {
            self.program.put(address, &[0; 4]);
        }
    }

    /// Put a string of the program in its place, whose `room` does not count the zero byte.
    fn put_string(&mut self, offset: u32, data: &[u8], room: usize) {
        let place = &mut self.program.data[offset as usize..][..room];
        place.fill(0);
        place[..data.len()].copy_from_slice(data);
    }

    /// Put changed blocks of a file back, with the program's tables of it.
    fn put_blocks(&mut self, blocks: &Blocks, changed: &BTreeMap<usize, Vec<u8>>) -> Result<()> {
        let data = self.disc.read_from(blocks.file, 0)?;
        let offsets = block_offsets(self.disc, blocks)?;
        let sizes = offsets[..blocks.count]
            .iter()
            .map(|offset| Ok(lz_varint::header(&data, *offset as usize)?.size as u32))
            .collect::<Result<Vec<u32>>>()?;
        let rebuilt = rebuilt_blocks(&data, &offsets, changed)?;
        self.program.put_tables(blocks, &sizes, &offsets, &rebuilt)?;
        self.files.whole.insert(blocks.file, rebuilt.data);
        Ok(())
    }

    fn library(&mut self, changes: &BTreeMap<String, Changes>) -> Result<()> {
        for ((section, fields), (blocks, name)) in LIBRARY_FIELDS.iter().zip(LIBRARY_FILES) {
            let Some(changes) = changes.get(*section) else { continue };
            let mut texts: BTreeMap<usize, BTreeMap<[u8; 4], Vec<u8>>> = BTreeMap::new();
            for (number, text) in changes {
                let name = string_name(section, *number);
                let width = LIBRARY_WIDTHS.iter().find(|(wide, _)| wide == section).map(|(_, width)| *width);
                let text = match width.filter(|_| LIBRARY_DESCRIPTIONS.contains(&(number % LIBRARY_STRIDE))) {
                    Some(width) => {
                        let what = "the library's description";
                        self.encoder.fitted(text, LIBRARY_SIZE, width, usize::MAX, self.wrap, what)
                    }
                    None => Ok(text.clone()),
                };
                let text = match text {
                    Ok(text) => text,
                    Err(why) => {
                        self.refusals.add(&name, why);
                        continue;
                    }
                };
                let Some(data) = self.encoded(&name, &text, Breaks::Byte) else { continue };
                if *section == HEROES_SECTION
                    && let Some((_, copy, room)) = HEROES.iter().find(|(hero, _, _)| hero == number)
                {
                    match data.len() <= *room {
                        true => self.put_string(*copy, &data, *room),
                        false => self.refusals.add(
                            &name,
                            format!("takes {} bytes, and the game has room for {room}: shorten it", data.len()),
                        ),
                    }
                }
                let field = fields.iter().find(|(_, field, _)| *field == number % LIBRARY_STRIDE);
                if let Some((tag, _, _)) = field {
                    texts.entry((number / LIBRARY_STRIDE) as usize).or_default().insert(**tag, data);
                }
            }
            let own = all_blocks(self.disc, blocks, name)?;
            let mut changed = BTreeMap::new();
            for (index, texts) in &texts {
                changed.insert(*index, rebuilt_library(&own[*index], texts)?);
            }
            self.put_blocks(blocks, &changed)?;
        }
        Ok(())
    }

    fn nisvdata(&mut self, changes: &BTreeMap<String, Changes>) -> Result<()> {
        let own = all_blocks(self.disc, &NISVDATA, "srwz-ps2: NISVDATA")?;
        let mut changed = BTreeMap::new();
        if let Some(changes) = changes.get(SQUADS_SECTION) {
            let mut block = own[SQUAD_BLOCK].clone();
            let entry = pack_entry(&block, 0, "block 4 of NISVDATA.BIN")?;
            for (number, text) in changes {
                let name = string_name(SQUADS_SECTION, *number);
                let Some(data) = self.encoded(&name, text, Breaks::Byte) else { continue };
                // The player may change it, and a saved game keeps it, so it is never kept elsewhere.
                if data.len() > SQUAD_BYTES {
                    self.refusals.add(&name, too_long(data.len(), SQUAD_BYTES));
                    continue;
                }
                let start = entry.start + *number as usize * SQUAD_RECORD + SQUAD_NAME.start;
                put_field(&mut block[start..start + SQUAD_NAME.len()], &data);
            }
            changed.insert(SQUAD_BLOCK, block);
        }
        for (section, index) in [(SR_POINT_SECTION, SR_POINT_BLOCK), (TUTORIAL_SECTION, TUTORIAL_BLOCK)] {
            let Some(changes) = changes.get(section) else { continue };
            let entries = pack_entries(&own[index]).unwrap_or_default();
            let index_end = if section == TUTORIAL_SECTION { entries.first().map_or(0, |entry| entry.end) } else { 0 };
            let mut texts = Encoded::new();
            for (number, text) in changes {
                let name = string_name(section, *number);
                if text.contains('\n') && *number as usize >= index_end {
                    self.refusals.add(&name, "is one line of a help page, and cannot have a line break");
                    continue;
                }
                texts.extend(self.encoded(&name, text, Breaks::Byte).map(|data| (*number, data)));
            }
            let mut pages = BTreeMap::new();
            for (page, entry) in entries.into_iter().enumerate() {
                if texts.range(entry.start as u32..entry.end as u32).next().is_some() {
                    let is_index = entry.end == index_end;
                    let rebuilt = if is_index { rebuilt_index } else { rebuilt_page };
                    pages.insert(page, rebuilt(&own[index], entry, &texts)?);
                }
            }
            changed.insert(index, repacked(&own[index], &pages)?);
        }
        if !changed.is_empty() {
            self.put_blocks(&NISVDATA, &changed)?;
        }
        Ok(())
    }

    fn hsfc(&mut self, changes: &BTreeMap<String, Changes>) -> Result<()> {
        let own = all_blocks(self.disc, &HSFC, "srwz-ps2: HSFC")?;
        let mut changed = BTreeMap::new();
        if let Some(changes) = changes.get(SUMMARY_SECTION) {
            let mut block = own[SUMMARY_BLOCK].clone();
            let entry = pack_entry(&block, 0, "block 0 of HSFC.BIN")?;
            for (number, text) in changes {
                let name = string_name(SUMMARY_SECTION, *number);
                let what = "a summary";
                let text = match self.encoder.fitted(text, SUMMARY_SIZE, SUMMARY_WIDTH, SUMMARY_LINES, self.wrap, what)
                {
                    Ok(text) => text,
                    Err(why) => {
                        self.refusals.add(&name, why);
                        continue;
                    }
                };
                for line in 0..SUMMARY_LINES {
                    let text = text.split('\n').nth(line).unwrap_or("");
                    let Some(data) = self.encoded(&name, text, Breaks::Byte) else { continue };
                    let Some(data) = self.fit(&name, data, SUMMARY_LINE - 1) else { continue };
                    let start = entry.start + (*number as usize * SUMMARY_LINES + line) * SUMMARY_LINE;
                    put_field(&mut block[start..start + SUMMARY_LINE], &data);
                }
            }
            changed.insert(SUMMARY_BLOCK, block);
        }
        if let Some(changes) = changes.get(CREDITS_SECTION) {
            let mut texts = Encoded::new();
            for (number, text) in changes {
                let name = string_name(CREDITS_SECTION, *number);
                texts.extend(self.encoded(&name, text, Breaks::Byte).map(|data| (*number, data)));
            }
            changed.insert(CREDITS_BLOCK, rebuilt_credits(&own[CREDITS_BLOCK], &texts)?);
        }
        if !changed.is_empty() {
            self.put_blocks(&HSFC, &changed)?;
        }
        Ok(())
    }

    fn prologue(&mut self, changes: &BTreeMap<String, Changes>) -> Result<()> {
        let Some(changes) = changes.get(PROLOGUE_SECTION) else { return Ok(()) };
        let own = all_blocks(self.disc, &PROLOGUE, "srwz-ps2: prologue")?;
        let mut texts: BTreeMap<usize, BTreeMap<usize, Vec<u8>>> = BTreeMap::new();
        for (number, text) in changes {
            let name = string_name(PROLOGUE_SECTION, *number);
            let own = decode(self.own(PROLOGUE_SECTION, *number), Breaks::Byte, self.encoder.looked_up);
            let most = own.split('\n').count();
            let what = "this part of the prologue";
            let text = match self.encoder.fitted(text, PROLOGUE_SIZE, PROLOGUE_WIDTH, most, self.wrap, what) {
                Ok(text) => text,
                Err(why) => {
                    self.refusals.add(&name, why);
                    continue;
                }
            };
            let Some(data) = self.encoded(&name, &text, Breaks::Byte) else { continue };
            let (block, place) = (number / PROLOGUE_STRIDE, number % PROLOGUE_STRIDE);
            texts.entry(block as usize).or_default().insert(place as usize, data);
        }
        let mut changed = BTreeMap::new();
        for (index, texts) in &texts {
            changed.insert(*index, rebuilt_prologue(&own[*index], texts, self.encoder.looked_up)?);
        }
        self.put_blocks(&PROLOGUE, &changed)
    }

    fn places(&mut self, changes: &BTreeMap<String, Changes>) -> Result<()> {
        for (number, text) in changes.get(PLACES_SECTION).into_iter().flatten() {
            let name = string_name(PLACES_SECTION, *number);
            let Some(data) = self.encoded(&name, text, Breaks::Byte) else { continue };
            if data.len() >= PLACE_FIELD {
                self.refusals.add(&name, format!("takes {} bytes, and has room for {}", data.len(), PLACE_FIELD - 1));
                continue;
            }
            let mut field = vec![0; PLACE_FIELD];
            put_field(&mut field, &data);
            self.files.patches.push((PLACES, u64::from(*number) * PLACE_FIELD as u64, field));
        }
        Ok(())
    }

    /// The names of terrain, which every map has its own copy of.
    fn terrain(&mut self, changes: &BTreeMap<String, Changes>) -> Result<()> {
        let Some(changes) = changes.get(TERRAIN_SECTION) else { return Ok(()) };
        let mut names: HashMap<Vec<u8>, Vec<u8>> = HashMap::new();
        for (number, text) in changes {
            let name = string_name(TERRAIN_SECTION, *number);
            let Some(data) = self.encoded(&name, text, Breaks::Byte) else { continue };
            let Some(data) = self.fit(&name, data, TERRAIN_BYTES) else { continue };
            names.insert(self.own(TERRAIN_SECTION, *number).to_vec(), data);
        }
        let data = self.disc.read_from(MAP_MODELS.file, 0)?;
        let offsets = block_offsets(self.disc, &MAP_MODELS)?;
        let starts: Vec<(usize, usize)> =
            offsets[..MAP_MODELS.count].iter().map(|offset| *offset as usize).enumerate().collect();
        let changed = in_parallel(&starts, |(index, start)| {
            let head = lz_varint::decompress_start(&data, *start, TERRAIN_START)?;
            let places: Vec<_> =
                terrain_names(&head).into_iter().filter(|name| names.contains_key(&head[name.clone()])).collect();
            if places.is_empty() {
                return Ok(None);
            }
            let mut block = lz_varint::decompress(&data, *start)?.0;
            for place in places {
                let name = &names[&head[place.clone()]];
                // What is after a name in its field is filled as the game's makers left it.
                block[place.start..place.start + name.len()].copy_from_slice(name);
                block[place.start + name.len()] = 0;
            }
            Ok(Some((*index, block)))
        });
        let changed: Vec<Option<(usize, Vec<u8>)>> = changed.into_iter().collect::<Result<_>>()?;
        self.put_blocks(&MAP_MODELS, &changed.into_iter().flatten().collect())
    }
}

/// The most bytes of a pilot's name in a squad's, which the game cuts there, and of a unit's, which with
/// what follows it is cut to 21: a text kept elsewhere is three bytes that must not be cut.
const PILOT_IN_SQUAD: usize = 16;
const UNIT_IN_SQUAD: usize = 18;
/// The room for a market's advertisement, with the zero byte that ends it.
const ADVERT_BYTES: usize = 128;
/// The most bytes of a name of terrain.
pub const TERRAIN_BYTES: usize = 20;

/// The most bytes of a name the player can give the hero or the squad: five of the game's characters.
const HERO_NAME: usize = 10;

/// How a summary is drawn, and how wide its lines may be.
/// The synopsis of a stage in the scenario chart.
const SYNOPSIS_SIZE: Size = Size { width: 16, advance: 16 };
pub const SYNOPSIS_WIDTH: usize = 448;
pub const SYNOPSIS_LINES: usize = 11;

/// How wide the descriptions of the library are, by section; they scroll, whatever their length.
const LIBRARY_SIZE: Size = Size { width: 21, advance: 21 };
pub const LIBRARY_WIDTHS: [(&str, usize); 3] =
    [("library-robots", 546), ("library-characters", 336), ("library-keywords", 504)];
/// The fields of an entry that are its descriptions.
const LIBRARY_DESCRIPTIONS: std::ops::RangeInclusive<u32> = 5..=6;

const SUMMARY_SIZE: Size = Size { width: 16, advance: 16 };
pub const SUMMARY_WIDTH: usize = 384;

fn too_long(taken: usize, room: usize) -> String {
    format!("takes {taken} bytes, and there is room for {room}: shorten it")
}

/// A title of the game's saves for the console's own browser: two bytes a character, with ASCII made wide.
fn card_title(text: &str) -> std::result::Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for char in text.chars() {
        let wide = match char {
            ' ' => BLANK,
            '!'..='~' => char::from_u32(char as u32 + WIDE_DIGITS).unwrap_or(char),
            _ => char,
        };
        let Some(code) = CODES.get(&wide) else {
            return Err(format!(
                "has {}, which the console's own browser, where this title is shown, does not draw",
                quoted(&char.to_string())
            ));
        };
        out.extend(code.to_be_bytes());
    }
    if out.len() > CARD_TITLE_BYTES {
        let (characters, room) = (out.len() / 2, CARD_TITLE_BYTES / 2);
        return Err(format!("is {characters} characters, and there is room for {room}: shorten it"));
    }
    Ok(out)
}

/// Fill a field with a text and zero bytes.
fn put_field(field: &mut [u8], data: &[u8]) {
    field.fill(0);
    field[..data.len()].copy_from_slice(data);
}

/// The box each line of a stage is shown in, by the line's offset: the narrower one of a line that
/// is shown in both.
fn dialogue_boxes(overlay: &Overlay) -> HashMap<u32, &'static DialogueBox> {
    let words: Vec<u32> = overlay.image.as_chunks::<4>().0.iter().map(|bytes| u32::from_le_bytes(*bytes)).collect();
    let mut found: HashMap<u32, &'static DialogueBox> = HashMap::new();
    for record in words.windows(RECORD_TEXT / 4 + 1) {
        let Some(line) = record[RECORD_TEXT / 4].checked_sub(STAGE_BASE) else { continue };
        let place = match record[0] {
            kind if SCENE_RECORDS.contains(&kind) => &SCENE,
            kind if CHOICE_KINDS.contains(&kind) => &ANSWERS,
            _ => &MAP,
        };
        let known = found.entry(line).or_insert(place);
        if place.answers || (place.width < known.width && !known.answers) {
            *known = place;
        }
    }
    found
}

/// Where the terms are of the glossary entries that a stage's lines link to, by line.
fn link_terms(overlay: &Overlay) -> BTreeMap<u32, Vec<u32>> {
    let image = &overlay.image;
    let inside = |address: u32| address.checked_sub(STAGE_BASE).filter(|offset| (*offset as usize) < image.len());
    let at = |offset: usize| word(image, offset).unwrap_or(0);
    let mut found: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for place in (0..image.len().saturating_sub(RECORD_SIZE - RECORD_TEXT)).step_by(4) {
        let (Some(line), Some(link)) = (inside(at(place)), inside(at(place + 8))) else { continue };
        let (Some(list), count) = (inside(at(link as usize)), at(link as usize + 4)) else { continue };
        for index in 0..count.min(MOST_LINKS) as usize {
            let term = inside(at(list as usize + 4 * index)).and_then(|entry| inside(at(entry as usize)));
            let terms = found.entry(line).or_default();
            terms.extend(term.filter(|term| !terms.contains(term)));
        }
    }
    found
}

/// A segment of the battle lines with some of its strings changed, and how many moved.
fn rebuilt_battle(segment: &[u8], strings: &Encoded) -> Result<(Vec<u8>, usize)> {
    let Some((records, count, text)) = battle_records(segment) else {
        return image_error("a segment of SRVC.BIN is not laid out as battle lines are");
    };
    // The records hold offsets from the start of the text: as addresses, with the text's start for
    // a base below zero, they are the words `move_strings` looks for among the records alone.
    let mut out = segment[text..].to_vec();
    let mut places: HashMap<u32, Vec<usize>> = HashMap::new();
    for record in 0..count {
        let at = records + 8 * record + 4;
        places.entry(word(segment, at).unwrap_or(0) + text as u32).or_default().push(at);
    }
    let items: Vec<(usize, usize, usize, std::ops::Range<usize>)> = strings
        .iter()
        .map(|(offset, data)| {
            let start = *offset as usize - text;
            let own = zero_ended(&out, start).map_or(out.len() - start, |text| text.len() + 1);
            (start, own, data.len() + 1, 0..usize::MAX)
        })
        .collect();
    let (stretches, found, _) = share_room(&items, None);
    for stretch in stretches {
        out[stretch].fill(0);
    }
    let mut head = segment[..text].to_vec();
    let mut moved = 0;
    for ((offset, data), place) in strings.iter().zip(found) {
        let place = place.unwrap_or_else(|| {
            let place = out.len();
            out.resize(place + data.len() + 1, 0);
            place
        });
        out[place..place + data.len()].copy_from_slice(data);
        moved += usize::from(place != *offset as usize - text);
        for at in places.get(offset).into_iter().flatten() {
            head[*at..at + 4].copy_from_slice(&(place as u32).to_le_bytes());
        }
    }
    head.extend(out);
    head.resize(head.len().next_multiple_of(BLOCK_ALIGNMENT), 0);
    Ok((head, moved))
}

/// A block of the library with some of its text changed: each chunk says its size, and two chunks
/// at the start the size of all that follows them.
fn rebuilt_library(block: &[u8], texts: &BTreeMap<[u8; 4], Vec<u8>>) -> Result<Vec<u8>> {
    let broken = || Error::Image("a library entry is not laid out as expected".into());
    let data = unmask(&block[pack_entry(block, 0, "a library block")?]);
    let mut out = data.get(..LIBRARY_HEAD).ok_or_else(broken)?.to_vec();
    let mut sizes = Vec::new();
    let mut at = LIBRARY_HEAD;
    while let Some(tag) = data.get(at..at + 4).filter(|tag| tag.iter().all(u8::is_ascii_alphanumeric)) {
        let size = word(&data, at + 4).ok_or_else(broken)? as usize;
        out.extend_from_slice(&data[at..at + 8]);
        if LIBRARY_VALUES.contains(&tag) {
            sizes.push(out.len());
            at += 8;
            continue;
        }
        let own = data.get(at + 8..at + 8 + size).ok_or_else(broken)?;
        let body = texts.get(tag).map_or(own, |text| &text[..]);
        let place = out.len() - 4;
        out[place..].copy_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(body);
        at += 8 + size;
    }
    for place in sizes {
        let size = (out.len() - place) as u32;
        out[place - 4..place].copy_from_slice(&size.to_le_bytes());
    }
    out.resize(out.len().next_multiple_of(BLOCK_ALIGNMENT), 0);
    repacked(block, &BTreeMap::from([(0, unmask(&out))]))
}

/// A help page with some of its strings changed: `texts` are by offset in the block.
fn rebuilt_page(block: &[u8], entry: std::ops::Range<usize>, texts: &Encoded) -> Result<Vec<u8>> {
    let broken = || Error::Image("a help page is not laid out as expected".into());
    let page = &block[entry.clone()];
    let end = 2 + usize::from(half(page, 0).ok_or_else(broken)?);
    let mut out = vec![0; 2];
    let mut at = 2;
    while at < end {
        let start = at + HELP_ITEM_HEADER;
        let own = zero_ended(page, start).ok_or_else(broken)?;
        out.extend_from_slice(&page[at..start]);
        out.extend_from_slice(texts.get(&((entry.start + start) as u32)).map_or(own, |text| &text[..]));
        out.push(0);
        at = start + own.len() + 1;
    }
    let Ok(size) = u16::try_from(out.len() - 2) else {
        return text_error("a help page takes more than 65,535 bytes: shorten its strings");
    };
    out[..2].copy_from_slice(&size.to_le_bytes());
    // What follows is a table that says its size the same way.
    let rest = page.get(end..).unwrap_or(&[]);
    let after = half(rest, 0).map_or(0, |size| 2 + usize::from(size));
    out.extend_from_slice(rest.get(..after).unwrap_or(rest));
    Ok(out)
}

/// The manual's index with some of its strings changed: `texts` are by offset in the block.
fn rebuilt_index(block: &[u8], entry: std::ops::Range<usize>, texts: &Encoded) -> Result<Vec<u8>> {
    let mut out = block[entry.start..entry.start + INDEX_STRINGS].to_vec();
    let mut at = entry.start + INDEX_STRINGS;
    while let Some(own) = zero_ended(&block[..entry.end], at) {
        out.extend_from_slice(texts.get(&(at as u32)).map_or(own, |text| &text[..]));
        out.push(0);
        at += own.len() + 1;
    }
    Ok(out)
}

/// The block of the credits with some of them changed: a table has the offset of each.
fn rebuilt_credits(block: &[u8], texts: &Encoded) -> Result<Vec<u8>> {
    let table = pack_entry(block, CREDITS_TABLE, "block 2 of HSFC.BIN")?;
    let text = pack_entry(block, CREDITS_TEXT, "block 2 of HSFC.BIN")?;
    let mut new_table = block[table.clone()].to_vec();
    let mut new_text = Vec::new();
    let mut placed: HashMap<usize, usize> = HashMap::new();
    for place in new_table.as_chunks_mut::<4>().0 {
        let offset = text.start + u32::from_le_bytes(*place) as usize;
        let own = zero_ended(&block[..text.end], offset).unwrap_or(&block[offset..text.end]);
        let at = *placed.entry(offset).or_insert_with(|| {
            let at = new_text.len();
            new_text.extend_from_slice(texts.get(&(offset as u32)).map_or(own, |text| &text[..]));
            new_text.push(0);
            at
        });
        *place = (at as u32).to_le_bytes();
    }
    repacked(block, &BTreeMap::from([(CREDITS_TABLE, new_table), (CREDITS_TEXT, new_text)]))
}

/// A block of the prologue with some of its text changed. The text is in a chunk inside another, and
/// both say their size, as the head of the whole does.
fn rebuilt_prologue(
    block: &[u8],
    texts: &BTreeMap<usize, Vec<u8>>,
    looked_up: &HashMap<u16, usize>,
) -> Result<Vec<u8>> {
    let broken = || Error::Image("a block of the prologue is not laid out as expected".into());
    let own = &block[pack_entry(block, 0, "a block of the prologue")?];
    let mut out = own.to_vec();
    // From the last, so that the offsets of the others hold.
    let chunks = prologue_chunks(own, looked_up);
    for (place, text) in texts.iter().rev() {
        let body = chunks.get(*place).ok_or_else(broken)?.clone();
        // The chunk that holds this one: the scene's own chunks follow one another from its head.
        let mut holder = PROLOGUE_HEAD;
        loop {
            let size = word(own, holder + 4).ok_or_else(broken)? as usize;
            if (holder + 8..holder + 8 + size).contains(&body.start) {
                break;
            }
            holder += 8 + size;
        }
        let grown = |size: u32| (i64::from(size) + text.len() as i64 - body.len() as i64) as u32;
        for at in [PROLOGUE_SIZE_FIELD, holder + 4, body.start - 4] {
            let size = grown(word(&out, at).ok_or_else(broken)?);
            out[at..at + 4].copy_from_slice(&size.to_le_bytes());
        }
        out.splice(body, text.iter().copied());
    }
    // The end is filled up to a multiple of 16 anew.
    let size = PROLOGUE_HEAD + word(&out, PROLOGUE_SIZE_FIELD).ok_or_else(broken)? as usize;
    out.truncate(size);
    repacked(block, &BTreeMap::from([(0, out)]))
}
