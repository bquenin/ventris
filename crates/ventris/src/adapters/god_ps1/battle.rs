//! What the bosses say in battle, from the scripts of the battles the story sets, in the program's
//! file `SLPS_009.44`.
//!
//! A battle has a number, which the game keeps at $800E3114. Battles 200 and up have a script: the
//! table at $98048 of the file holds the address of each, for battles 200 to 255, and the routine at
//! $80034A6C reads the entry of battle `n` at `n - 200`. The scripts follow the table, one after
//! another, from $98128 to $9AC23. A script is commands of one byte, some with one or two bytes after
//! them, and strings written as the dialogue is (see `decode`), each up to its zero byte. Nothing
//! points at a string: where one starts is known only by reading the script from its start, command
//! by command, as the game does. The lengths below are those the game's own two readers give.
//!
//! As the battle starts, the routine at $80034A6C reads the script's first commands, through its
//! table at $80010510, up to a command it has no entry for, or a zero byte:
//!
//! - $01 and a string: shown as the battle starts, in place of the game's 「モンスターがあらわれた！！」.
//! - $02 and a string: shown when the party wins, in place of the game's own message. The routine
//!   at $80042B18 copies it, with the routine at $80033388, into the list of the battle's last
//!   messages at $800FDB28, which takes 48 bytes for each; the experience, the money and an item the
//!   party wins are written after it, 48 bytes on each time.
//! - $14 and a string: shown when the battle ends with neither side beaten, which the game notes at
//!   $800E3072; the task at $80043544 gives the window the string itself. Only battles 238 to 240,
//!   against the party's own anger, sorrow and anxiety, have one: that the feeling is gone. The
//!   routine at $80039704 ends 238 so when the monster has all its hit points, 240 when three fields
//!   of the record of each member standing are empty (by what the monsters say, what they wear and
//!   hold), and 239 when both hold. A party that loses sees the game's own 「…はまけてしまった・・・」.
//! - $05 and one byte, and $04, $08, $0D and $12 alone: settings of the battle.
//!
//! The routine that skips a string there, $800349E8, reads it as the dialogue's own routine does:
//! $01 to $0A and $0C take the next byte with them, $0F the next, and the one after if the next is a
//! zero byte.
//!
//! As the battle goes on, the routine at $80034C58 reads on from where the first left off, through
//! its table at $80010560, until a zero byte or a command it has no entry for, where it stays:
//!
//! - $03 waits until the first round is over, $07 and one byte until the count of rounds, which
//!   starts at 0 as the battle starts ($800E3098), is that number, and $0C does not wait. A string
//!   follows each, which the battle's window shows (the task at $800434C8).
//! - After such a string, $06 and two strings, as many times as there are: the game asks はい or
//!   いいえ, with its own string, and shows the first string for はい, the second for いいえ.
//! - $0B and one byte waits for that round, $13 and one byte until the first monster's hit points are
//!   below that many hundredths of its most; $05, $09, $0A and $10 with one byte, and $11 with two,
//!   make something happen (a sound, an attack); $0D, $0E, $0F and $12 are alone. No string follows
//!   any of them.
//!
//! Read that way, each script stops at a zero byte just before the next script, but six, where the
//! game stops earlier: the bytes left up to the next script are the end of an older version of the
//! text, which no routine reads. In battle 210 they hold a whole line, ダークソルジャー's last words.
//! They are not taken.
//!
//! The battle's window, which the routine at $80024480 opens for every string here, is 18 cells wide
//! and 4 lines high, each cell 12 pixels square, smaller than the field's 14. When a line reaches the
//! window's width, the game goes on at the start of the next line by itself; when the window is
//! full, it scrolls.
//!
//! The strings are section `battle`, each numbered by its offset in the program's file, which no later
//! finding changes. They are in no stretch of the text of section `program` (see `program::TEXT`).
//!
//! Putting changed strings back (`write_scripts`). A string is found by reading its script from the
//! start, and nothing in a script says where anything else in it is, so a script with strings of
//! other lengths reads as well; and nothing but the table points at a script, so a script can go
//! anywhere in what the program loads, as a whole, with its entry of the table changed. The program's
//! file cannot grow, so the scripts a pack changes share the room they had between them, 11,004 bytes
//! if every one changes, the 94 bytes no routine reads included, and then take what the program's own
//! strings leave of theirs when the pack changes those too (see `program::Written::left`). Where that
//! is not enough, the program's strings the pack leaves as they are and the game repeats are written
//! once, which leaves about 20,000 bytes more (see `program::repeated`). The game's routine that skips a
//! string takes the byte after a `RUN` ($0A, see `vwf`) with it, which is always a character's, so it
//! finds the end of a string with runs where the text ends (`skipped` checks each).
//!
//! The string shown when the party wins has 48 bytes, the first place of the list of the battle's last
//! messages, and the messages after it, the experience and the rest, are written over what is longer.
//! The game's own of battle 217 is 132 bytes, and is seen whole, as no message follows it. When a pack
//! changes one, the build makes the game show it from the script itself, whatever its length, and leave
//! its place in the list alone. It does so for the battles whose string the pack changes, and those
//! alone: any other's is copied and shown as it always was (`SHOW_WON`).

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use super::program::{PROGRAM_BASE, program_file};
use super::{ByteCodes, image_error, read_text};
use crate::error::{Error, Result};
use crate::placement::{pack_room, share_room};
use crate::platforms::asm_mips::assemble;
use crate::platforms::mips::number;
use crate::platforms::ps1::Disc;
use crate::platforms::ps1::exe;
use crate::script::string_name;

pub const BATTLE_SECTION: &str = "battle";
/// Where the table of the scripts is in the program's file, and how many entries it has.
pub const SCRIPTS: usize = 0x9_8048;
pub const SCRIPT_COUNT: usize = 56;
/// Where the scripts end, just past the zero byte that ends the last one.
pub const SCRIPTS_END: usize = 0x9_AC24;
/// The battle's window: cells across, each a glyph of the small font wide. It has as many lines as
/// the dialogue's.
pub const COLUMNS: usize = 18;

/// What a translator is told about the speeches. The bytes are counted by a test.
pub const LIMITS: &str = "the battle's window shows 4 lines of 216 pixels, 204 in a spoken line ({SAY}); Latin letters, \
                          digits, spaces and punctuation are each drawn at their own width, from 2 to 9 pixels and 4 \
                          for a space, so a line holds about 34 of them (12 pixels each with the build option \
                          full-width), and a kana, a kanji or a mark of the game's own font takes 12; lines are \
                          broken at spaces, and a {WAIT} is put in where the window would fill, counting a name the \
                          game fills in as 72 pixels, a number as 72 and a word as 96 (with wrapping off, a line \
                          wider than the window is refused); a string may be longer than the game's own: the scripts \
                          a pack changes, each a battle's speeches in one piece, share the room they had between \
                          them, 11,004 bytes if every one changes, and what the strings of program leave of theirs, \
                          those the game repeats being written once where that is needed; a letter drawn at its own width taking one byte and each run of them one \
                          more, a kana one, and the pairs of letters a pack writes most a byte for two";
/// The number of the battle the table's first entry is for.
pub const FIRST_BATTLE: u32 = 200;

/// The strings that answer the game's question, はい or いいえ: the one shown for はい, then the one
/// for いいえ, each named by its offset in the program's file. The text itself does not show it.
pub const ANSWERS: [(u32, u32); 5] =
    [(0x9_824F, 0x9_827E), (0x9_86A1, 0x9_86EA), (0x9_8A23, 0x9_8A3A), (0x9_8AA9, 0x9_8ADA), (0x9_8B5B, 0x9_8B72)];

/// The program's string the game asks its question with, はい and いいえ, as section `program` names it:
/// its offset in the file, $B6CA5.
pub const CHOICE: u32 = 0xB_6CA5;

/// When the battle shows a string of its script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum When {
    /// As the battle starts ($01).
    Start,
    /// When the party wins ($02).
    Won,
    /// When the battle ends with neither side beaten ($14).
    Settled,
    /// Once the first round is over ($03).
    AfterFirstRound,
    /// When the count of rounds is this number ($07).
    Round(u8),
    /// Without waiting, after what comes before ($0C).
    Next,
    /// After the game asks はい or いいえ, for はい ($06, the first of its two strings).
    Yes,
    /// The same, for いいえ.
    No,
}

/// One string of a battle's script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Line {
    /// The battle's number, from 200.
    pub battle: u32,
    pub when: When,
    /// The string, without its zero byte.
    pub data: Vec<u8>,
}

/// What follows a command: how many bytes, and whether a string comes after them.
struct Follows {
    bytes: usize,
    string: Option<When>,
}

const fn bytes(bytes: usize) -> Option<Follows> {
    Some(Follows { bytes, string: None })
}

/// A command the battle reads as it starts (the routine at $80034A6C), and what follows it; none for
/// a byte where it stops.
fn first_command(command: u8) -> Option<Follows> {
    match command {
        0x01 => Some(Follows { bytes: 0, string: Some(When::Start) }),
        0x02 => Some(Follows { bytes: 0, string: Some(When::Won) }),
        0x14 => Some(Follows { bytes: 0, string: Some(When::Settled) }),
        0x05 => bytes(1),
        0x04 | 0x08 | 0x0D | 0x12 => bytes(0),
        _ => None,
    }
}

/// A command the battle reads as it goes on (the routine at $80034C58), with the byte after it, and
/// what follows it; none for a byte where it stops.
fn later_command(command: u8, after: Option<u8>) -> Option<Follows> {
    match command {
        0x03 => Some(Follows { bytes: 0, string: Some(When::AfterFirstRound) }),
        0x07 => Some(Follows { bytes: 1, string: Some(When::Round(after?)) }),
        0x0C => Some(Follows { bytes: 0, string: Some(When::Next) }),
        0x05 | 0x09 | 0x0A | 0x0B | 0x10 | 0x13 => bytes(1),
        0x11 => bytes(2),
        0x0D | 0x0E | 0x0F | 0x12 => bytes(0),
        _ => None,
    }
}

/// The command that puts a question after a string, with the two strings that answer it.
const QUESTION: u8 = 0x06;

/// A battle's script, read as the game reads it from `start` in `file`: each string, with where it
/// starts and when it is shown, and the offset of the byte where the game stops, a zero byte or a
/// command it does not know. It fails where a string or a command runs past the file, or a string
/// holds a byte that is no text, so that a string is never taken wrong unseen.
pub fn read_script(
    file: &[u8],
    start: usize,
    codes: &ByteCodes,
) -> std::result::Result<(Vec<(usize, When)>, usize), String> {
    let mut strings = Vec::new();
    let mut at = start;
    let byte = |at: usize| file.get(at).copied().ok_or_else(|| format!("its script runs past the file at ${at:X}"));
    // The string at `at`, up to its zero byte: where the next thing starts.
    let string = |at: usize, when: When, strings: &mut Vec<(usize, When)>| match read_text(&file[at..], codes) {
        Some((length, _)) => {
            strings.push((at, when));
            Ok(at + length + 1)
        }
        None => Err(format!("its string at ${at:X} is not text up to a zero byte")),
    };
    let mut first = true;
    loop {
        let command = byte(at)?;
        if command == 0 {
            return Ok((strings, at));
        }
        let follows = match first.then(|| first_command(command)).flatten() {
            Some(follows) => follows,
            None => {
                first = false;
                // A round's number is part of its command, so a script that ends before it is cut
                // short, not stopped.
                let after = if command == 0x07 { Some(byte(at + 1)?) } else { file.get(at + 1).copied() };
                match later_command(command, after) {
                    Some(follows) => follows,
                    None => return Ok((strings, at)),
                }
            }
        };
        at += 1 + follows.bytes;
        byte(at - 1)?;
        let Some(when) = follows.string else { continue };
        at = string(at, when, &mut strings)?;
        if !first {
            while byte(at)? == QUESTION {
                at = string(at + 1, When::Yes, &mut strings)?;
                at = string(at, When::No, &mut strings)?;
            }
        }
    }
}

/// Every battle's strings, each under its offset in the program's file.
pub type BattleText = BTreeMap<u32, Line>;

/// Every battle's strings, read once for an open disc.
pub fn battle_text(disc: &Disc) -> Result<Arc<BattleText>> {
    disc.keep("god-ps1 battle text", || {
        let file = program_file(disc)?;
        let codes = &super::program(disc)?.codes;
        read_battles(&file, codes)
    })
}

/// A battle's script, as it is in the program's file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BattleScript {
    pub battle: u32,
    /// From its first byte to just past the one where the game stops reading.
    pub bytes: Range<usize>,
    /// Where the next script starts: what is between is read by no routine.
    pub end: usize,
    /// Where each of its strings starts, and when the battle shows it.
    pub strings: Vec<(usize, When)>,
}

/// Every battle's script, in the order of the table, which is that of the file.
pub fn scripts(file: &[u8], codes: &ByteCodes) -> Result<Vec<BattleScript>> {
    let mut found: Vec<BattleScript> = Vec::new();
    for entry in 0..SCRIPT_COUNT {
        let battle = FIRST_BATTLE + entry as u32;
        let start = number(file, SCRIPTS + 4 * entry)
            .and_then(|address| (address & UNMARKED).checked_sub(PROGRAM_BASE & UNMARKED))
            .filter(|start| (*start as usize) < file.len());
        let Some(start) = start.map(|start| start as usize) else {
            return image_error(format!("the program has no script for battle {battle} where its table says"));
        };
        let (strings, stop) = match read_script(file, start, codes) {
            Ok(read) => read,
            Err(problem) => return image_error(format!("battle {battle}: {problem}")),
        };
        found.push(BattleScript { battle, bytes: start..stop + 1, end: stop + 1, strings });
    }
    for index in 0..found.len() {
        let next = found.get(index + 1).map_or(SCRIPTS_END, |script| script.bytes.start);
        found[index].end = next.max(found[index].bytes.end);
    }
    Ok(found)
}

/// The strings of every battle's script, in a program's file.
pub fn read_battles(file: &[u8], codes: &ByteCodes) -> Result<BattleText> {
    let mut lines = BTreeMap::new();
    for script in scripts(file, codes)? {
        for (at, when) in script.strings {
            let (length, _) = read_text(&file[at..], codes).unwrap_or_default();
            lines.insert(at as u32, Line { battle: script.battle, when, data: file[at..at + length].to_vec() });
        }
    }
    Ok(lines)
}

// --- putting the scripts back ------------------------------------------------

/// Makes the game show the string for a battle won from the script, for the battles whose string a
/// pack changes, and leaves every other battle as it was.
///
/// The game copies the string into the first place of the list of the battle's last messages, which
/// holds 48 bytes, and shows the list. Which battles are changed is told by the address of the script
/// in the table: a changed one's is written with its high bit off (`UNMARKED`), where the console has
/// the same memory again, and the game takes the address of everything in a script from the script's. So
/// the string's address, at $800E2FC0, has its high bit set in a battle left as it is, and not in a
/// changed one. The routine that fills the list ($80042B18) copies the string only where the bit is
/// set, and the task that shows the list ($80043144) gives the window the string itself where the
/// address is not zero and the bit is not set, and the first place of the list everywhere else.
const SHOW_WON: &str = "
        org $80042BB0           ; the copy into the list: v0 is the string's address, and not zero
        bgez  v0, $80042BD8
        addiu s0, s0, 1         ; the first place of the list is taken either way
        lui   a0, %hi($800FDB28)
        move  a1, v0
        jal   $80033388
        addiu a0, a0, %lo($800FDB28)
        nop
        nop
        nop
        nop
        org $800431C4           ; the first message: the script's own, or the first of the list
        lui   v1, %hi($800E2FC0)
        lw    v1, %lo($800E2FC0)(v1)
        lui   a0, %hi($800E321C)
        lw    a0, %lo($800E321C)(a0)
        bgtz  v1, .shown
        move  a1, v1
        lui   a1, %hi($800FDB28)
        addiu a1, a1, %lo($800FDB28)
.shown:
        nop
        jal   $8002681C
        nop
";

/// What is left of an address once the bits that say which of the console's views of its memory it is
/// in are taken off: $800A8128 and $000A8128 are the same byte.
const UNMARKED: u32 = 0x1FFF_FFFF;

/// The words of the game's code that `SHOW_WON` counts on, by address: the call that copies the
/// string, and the call that gives the window its first message.
const WON_CALLS: [(u32, u32); 2] = [(0x8004_2BD0, 0x0C00_CCE2), (0x8004_31E8, 0x0C00_9A07)];

/// What writing the changed scripts back gave.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Written {
    /// The bytes to write in the program's file, each with its offset, in this order.
    pub patches: Vec<(usize, Vec<u8>)>,
    /// How many scripts changed, and how many of them moved.
    pub scripts: usize,
    pub moved: usize,
    /// The bytes the changed scripts take, the room they had between them, and how many of the bytes
    /// are in the room the program's strings left.
    pub used: usize,
    pub room: usize,
    pub elsewhere: usize,
}

/// How many bytes the game's routine that skips a string of a script ($800349E8) goes over before the
/// zero byte it stops at: $01 to $0A and $0C take the next byte with them, $0F the next, and the one
/// after if the next is a zero byte.
pub fn skipped(data: &[u8]) -> Option<usize> {
    let mut at = 0;
    loop {
        at += match *data.get(at)? {
            0x00 => return Some(at),
            0x01..=0x0A | 0x0C => 2,
            0x0F if *data.get(at + 1)? == 0 => 3,
            0x0F => 2,
            _ => 1,
        };
    }
}

/// A script with some of its strings changed: `changed` gives each by its offset, without its zero
/// byte.
fn script_with(file: &[u8], script: &BattleScript, changed: &BTreeMap<u32, Vec<u8>>, codes: &ByteCodes) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = script.bytes.start;
    for (start, _) in &script.strings {
        let Some(data) = changed.get(&(*start as u32)) else { continue };
        let (length, _) = read_text(&file[*start..], codes).unwrap_or_default();
        out.extend(&file[at..*start]);
        out.extend(data);
        at = start + length;
    }
    out.extend(&file[at..script.bytes.end]);
    out
}

/// Write the scripts of the battles whose strings a pack changes back into the program's file (see the
/// module's comment). `changed` gives each string by its offset, as its new bytes without the zero
/// byte that ends it, and `spare` the room the program's own strings left, as offsets in the file.
///
/// What it cannot place, it says, in words a translator can act on.
pub fn write_scripts(
    file: &[u8],
    scripts: &[BattleScript],
    changed: &BTreeMap<u32, Vec<u8>>,
    spare: &[Range<usize>],
    codes: &ByteCodes,
) -> Result<std::result::Result<Written, String>> {
    let name = |offset: u32| string_name(BATTLE_SECTION, offset);
    // A string the game would not find the end of would take the rest of its script with it.
    let unread: Vec<String> = changed
        .iter()
        .filter(|(_, data)| skipped(&[data.as_slice(), &[0]].concat()) != Some(data.len()))
        .map(|(offset, _)| {
            format!(
                "string {}: the game would not find where it ends, and would read the rest of the battle's script \
                 wrong: take out what it writes by its bytes ({{RUN}}, {{B:..}}, {{K:....}}, {{W:....}})",
                name(*offset)
            )
        })
        .collect();
    if !unread.is_empty() {
        return Ok(Err(unread.join("\n")));
    }

    let moving: Vec<(&BattleScript, Vec<u8>)> = scripts
        .iter()
        .filter(|script| script.strings.iter().any(|(at, _)| changed.contains_key(&(*at as u32))))
        .map(|script| (script, script_with(file, script, changed, codes)))
        .collect();
    // Each changed script brings its room, with the bytes no routine reads after it. A script left as
    // it is brings those bytes alone, and the program's strings what they left; neither needs any.
    let anywhere = 0..usize::MAX;
    let mut needs: Vec<(usize, usize, usize, Range<usize>)> = moving
        .iter()
        .map(|(script, bytes)| (script.bytes.start, script.end - script.bytes.start, bytes.len(), anywhere.clone()))
        .collect();
    let left_alone = scripts.iter().filter(|script| moving.iter().all(|(other, _)| other.battle != script.battle));
    let unread = left_alone.map(|script| script.bytes.end..script.end);
    let gives = unread.chain(spare.iter().cloned()).filter(|room| !room.is_empty());
    needs.extend(gives.map(|room| (room.start, room.len(), 0, anywhere.clone())));
    let placed = |places: &[Option<usize>]| places[..moving.len()].iter().all(Option::is_some);
    let mut shared = share_room(&needs, None);
    if !placed(&shared.1) {
        shared = pack_room(&needs, None);
    }
    let (stretches, places, largest) = shared;
    let used = moving.iter().map(|(_, bytes)| bytes.len()).sum();
    let room = needs[..moving.len()].iter().map(|need| need.1).sum();
    if !placed(&places) {
        let lines: String = moving
            .iter()
            .zip(&places)
            .filter(|(_, place)| place.is_none())
            .map(|((script, bytes), _)| {
                let first = script.strings.iter().map(|(at, _)| *at as u32).find(|at| changed.contains_key(at));
                let first = first.map(name).unwrap_or_default();
                format!("\n  battle {} ({first} on) needs {} bytes", script.battle, bytes.len())
            })
            .collect();
        let all: usize = needs.iter().map(|need| need.1).sum();
        return Ok(Err(format!(
            "the speeches of some battles found no place: those of the battles a pack changes, each battle's in one \
             piece, share the room they had between them, {room} bytes here, and {} bytes more that the strings \
             of section program leave, and this pack's need {used}; the largest piece left has {largest}. Shorter \
             text in any of them makes room, and so do shorter strings of program, above all the same text where \
             the game's own repeats{lines}",
            all - room
        )));
    }

    let mut written = Written { scripts: moving.len(), used, room, ..Written::default() };
    // The room the changed scripts had is cleared first; what the program's strings left already is.
    for (script, _) in &moving {
        written.patches.push((script.bytes.start, vec![0; script.end - script.bytes.start]));
    }
    debug_assert!(!stretches.is_empty());
    let won = |(at, when): &(usize, When)| *when == When::Won && changed.contains_key(&(*at as u32));
    let mut any_won = false;
    for ((script, bytes), place) in moving.iter().zip(&places) {
        let place = place.expect("every script has a place");
        written.moved += usize::from(place != script.bytes.start);
        written.elsewhere += if (SCRIPTS..SCRIPTS_END).contains(&place) { 0 } else { bytes.len() };
        written.patches.push((place, bytes.clone()));
        let entry = SCRIPTS + 4 * (script.battle - FIRST_BATTLE) as usize;
        let mut address = place as u32 + PROGRAM_BASE;
        if script.strings.iter().any(won) {
            // The mark by which the game knows to show this battle's string from its script.
            address &= UNMARKED;
            any_won = true;
        }
        written.patches.push((entry, address.to_le_bytes().to_vec()));
    }
    if any_won {
        written.patches.extend(show_won(file)?);
    }
    Ok(Ok(written))
}

/// The changes to the program's file that make the game show the string for a battle won from its
/// script (see `SHOW_WON`). Refused where the file does not have the calls there.
fn show_won(file: &[u8]) -> Result<Vec<(usize, Vec<u8>)>> {
    for (address, call) in WON_CALLS {
        if number(file, exe::offset(file, address, 4)?) != Some(call) {
            return Err(Error::Image(format!(
                "the program's file does not have the call that shows a battle's last messages at ${address:08X} \
                 ({call:08X}), which the build changes: it is not the game's own file"
            )));
        }
    }
    exe::code_patches(file, &assemble(SHOW_WON, &[])?.segments)
}

/// What a translator is told about section `battle`: with no number, about the section's file, and
/// with one, about a string.
pub fn note(number: Option<u32>) -> Option<String> {
    let Some(number) = number else {
        return Some(
            "What the bosses say in battle, from the scripts of the battles the story sets (battles 200 to 255, in \
             the order of the program's file), and the messages that take the place of the battle's own when one of \
             them starts, is won, or ends with neither side beaten. A string is named by where it is in the program's \
             file, so the numbers have gaps. It is written as the dialogue is, and shown in the battle's window: 4 \
             lines of 18 cells, each a little smaller than the field's. A line longer than the window goes on at the \
             start of the next by itself, and a full window scrolls. A speech starts with who speaks, on a line of \
             its own, then {SAY}; a {CLEAR} before the name starts it in an empty window. The window closes as soon \
             as a string ends, so a string keeps the {WAIT}, {HOLD} or {PAUSE:..} the game's own ends with; one that \
             a question follows ends with a line break instead, and the question's はい and いいえ go on that new line. \
             Several bosses speak in more than one battle."
                .to_string(),
        );
    };
    ANSWERS.iter().find_map(|(yes, no)| {
        let (word, question) = match number {
            _ if number == *yes => ("はい", "just before"),
            _ if number == *no => ("いいえ", "two before"),
            _ => return None,
        };
        Some(format!(
            "What the boss says if the player answers {word} to the question the game asks after the string \
             {question}. The game's own はい and いいえ are program.{CHOICE}."
        ))
    })
}
