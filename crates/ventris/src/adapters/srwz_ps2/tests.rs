use crate::adapter::declaration_faults;
use crate::text::from_hex;

use super::*;

fn hex(bytes: &str) -> Vec<u8> {
    from_hex(bytes).unwrap()
}

/// A table of glyphs for codes from 0x989F up, made up here: 翅 (E3C0) draws glyph 1059.
fn table() -> HashMap<u16, usize> {
    HashMap::from([(0xE3C0, 1059)])
}

fn decoded(bytes: &str) -> String {
    decode(&hex(bytes), Breaks::Byte, &table())
}

fn encoded(text: &str) -> Result<Vec<u8>> {
    encode(text, Breaks::Byte, &table())
}

/// What a translator is told when something is refused.
fn message<T>(result: Result<T>) -> String {
    match result {
        Err(error @ Error::Text(_)) => error.to_string(),
        Err(other) => panic!("refused, but not in words for a translator: {other:?}"),
        Ok(_) => panic!("it was not refused"),
    }
}

/// The game's disc, opened, or None, with a word about why, where it is not there to test with.
fn game() -> Option<Disc> {
    Some(Disc::open(&crate::testing::game("srwz-ps2")?).unwrap())
}

#[test]
fn the_adapter_declares_itself_properly() {
    assert_eq!(declaration_faults(&ADAPTER), Vec::<String>::new());
    assert!(KINDS.iter().all(|kind| kind.insert));
    let kind = |section: &str| ADAPTER.kind_of(section).map(|kind| kind.name);
    assert_eq!(
        (kind("stg_010"), kind("stg_003a"), kind("stg_clear"), kind("flow")),
        (Some("dialogue"), Some("dialogue"), Some("dialogue"), Some("dialogue"))
    );
    assert_eq!((kind("stg_010-info"), kind("flow-info")), (Some("captions"), Some("captions")));
    assert_eq!(
        (kind("battle_267"), kind("battle_1"), kind("compdata"), kind("program")),
        (Some("battle"), None, Some("lists"), Some("menus"))
    );
    assert_eq!(
        (kind("library-robots"), kind("library-keywords"), kind("srpoint"), kind("tutorial")),
        (Some("library"), Some("library"), Some("help"), Some("help"))
    );
    assert_eq!(
        (kind("summary"), kind("credits"), kind("prologue"), kind("places"), kind("squads")),
        (Some("summaries"), Some("credits"), Some("prologue"), Some("places"), Some("squads"))
    );
    assert_eq!(
        (kind("pilots"), kind("terrain"), kind("map-squads"), kind("messages")),
        (Some("pilots"), Some("terrain"), Some("map squads"), Some("messages"))
    );
    assert_eq!((kind("stg_"), kind("stage"), kind("library-weapons")), (None, None, None));
}

#[test]
fn the_font_draws_a_code_by_its_formula_below_989f_and_by_the_programs_table_above() {
    let table = table();
    let glyph = |char: char| glyph_of(CODES[&char], &table);
    // Checked against the font: a wide digit, capital and kana, the first kanji, the last of the
    // linear part, and the NEC row.
    assert_eq!((glyph('０'), glyph('Ａ'), glyph('ぁ'), glyph('ア')), (Some(207), Some(224), Some(287), Some(385)));
    assert_eq!((glyph('亜'), glyph('腕'), glyph('①'), glyph('Ⅱ')), (Some(1439), Some(4466), Some(1152), Some(1173)));
    assert_eq!(glyph('翅'), Some(1059));
    // A code from 0x989F up that the table lacks is drawn blank, and so is a first byte past 0x98.
    assert_eq!((glyph('弌'), glyph_of(0x989F, &table), glyph_of(0x9940, &table)), (None, None, None));
    assert_eq!((code_at(0), code_at(207), code_at(1439), code_at(GLYPH_COUNT - 1)), (0x8140, 0x824F, 0x889F, 0x987F));
    for index in 0..GLYPH_COUNT {
        assert_eq!(glyph_of(code_at(index) as u16, &table), Some(index));
    }
}

#[test]
fn characters_are_code_page_932_with_the_nec_row() {
    assert_eq!(
        (character(0x8140), character(0x82A0), character(0x8754), character(0x8794)),
        (Some('　'), Some('あ'), Some('Ⅰ'), Some('∑'))
    );
    assert_eq!((character(0x875E), character(0x8776), character(0x879D)), (None, None, None));
    // A character the NEC row has twice over is written with the standard's code.
    assert_eq!((CODES[&'≒'], CODES[&'∵'], CODES[&'∑']), (0x81E0, 0x81E6, 0x8794));
    assert_eq!(NEC_ROW.iter().map(|(trail, _)| *trail).max(), Some(0x9C));
    // The standard's reading is shown; the one Windows gives is taken as well.
    assert_eq!((character(0x8160), CODES[&'〜'], CODES[&'～']), (Some('〜'), 0x8160, 0x8160));
}

#[test]
fn a_string_is_characters_line_breaks_and_tags() {
    // 翅 is drawn through the table; the NEC row's duplicate of ≒ keeps its code; a level-2 kanji the
    // table lacks keeps its code too.
    assert_eq!(decoded("82 a0 0a 87 55 e3 c0 87 90 e3 c1"), "あ\nⅡ翅{G:8790}{G:E3C1}");
    assert_eq!(encoded("あ\nⅡ翅{G:8790}{G:E3C1}").unwrap(), hex("82 a0 0a 87 55 e3 c0 87 90 e3 c1"));
    // The battle lines write a line break as `\n`, and a byte 0x0A there is a byte like any other.
    let table = table();
    assert_eq!(decode(&hex("81 75 5c 6e 81 76 0a"), Breaks::Escaped, &table), "「\n」{0A}");
    assert_eq!(encode("「\n」{0A}", Breaks::Escaped, &table).unwrap(), hex("81 75 5c 6e 81 76 0a"));
    // What the font lacks is refused, in words a translator can act on.
    assert_eq!(message(encoded("Hi")), "the game's font has no 'H'");
    assert_eq!(message(encoded("{G:4142}")), "unknown tag {G:4142}");
}

#[test]
fn the_names_the_stages_fill_in_are_tags() {
    let text = "{HERO}{HERO_FULL}{HERO_SHORT}{HERO_FAMILY}{SQUAD}";
    assert_eq!(decoded("24 6e 24 46 24 66 24 6c 24 63"), text);
    assert_eq!(encoded(text).unwrap(), hex("24 6e 24 46 24 66 24 6c 24 63"));
    // `$` before any other letter is two bytes of their own.
    assert_eq!(decoded("24 78"), "{24}{78}");
    assert_eq!(message(encoded("{HERO:01}")), "unknown tag {HERO:01}");
}

#[test]
fn the_drawing_loops_codes_are_tags_with_their_bytes() {
    // 0x2E to 0x3D, each with the byte after it where it takes one.
    let bytes = "2e 2f 30 01 31 0e 32 10 33 09 34 10 35 09 36 02 37 03 38 04 39 05 3a 3b 3c 3d";
    let text = "{2E}{2F}{30:01}{31:0E}{WIDTH:10}{HEIGHT:09}{ADVANCE:10}{LINE_STEP:09}{36:02}{37:03}{38:04}{39:05}\
                {GIVEN_NAME}{FAMILY_NAME}{SHORT_NAME}{SQUAD_NAME}";
    assert_eq!(decoded(bytes), text);
    assert_eq!(encoded(text).unwrap(), hex(bytes));
    // The names of the codes that take a byte may be their numbers.
    assert_eq!(encoded("{32:10}{3A}").unwrap(), hex("32 10 3a"));
    // A code whose byte is missing, at the end of the string, is the byte alone.
    assert_eq!(decoded("82 a0 31"), "あ{31}");
    assert_eq!(encoded("あ{31}").unwrap(), hex("82 a0 31"));
    assert_eq!(message(encoded("{WIDTH}")), "{WIDTH} needs 1 parameter bytes");
    assert_eq!(message(encoded("{GIVEN_NAME:01}")), "{GIVEN_NAME:01} needs 0 parameter bytes");
    // Any other byte is its number; a zero byte ends the string and is no tag.
    assert_eq!(decoded("1f 41 b1"), "{1F}{41}{B1}");
    assert_eq!(encoded("{1F}{41}{B1}").unwrap(), hex("1f 41 b1"));
    assert_eq!(message(encoded("{00}")), "unknown tag {00}");
}

#[test]
fn icons_and_the_bracketed_code_are_kept_as_written() {
    // <14>, <-5> and [10], as the data lists' help writes them.
    let bytes = "3c 31 34 3e 82 a0 3c 2d 35 3e 5b 31 30 5d";
    assert_eq!(decoded(bytes), "{<14>}あ{<-5>}{[10]}");
    assert_eq!(encoded("{<14>}あ{<-5>}{[10]}").unwrap(), hex(bytes));
    // An unclosed one is the codes it is made of.
    assert_eq!(decoded("3c 31 34"), "{SHORT_NAME}{31:34}");
    assert_eq!(message(encoded("{<1a>}")), "unknown tag {<1a>}");
}

#[test]
fn text_is_told_from_what_merely_points_at_it() {
    let table = table();
    assert!(reads_as_text(&hex("82 a0 0a 24 6e 3a"), &[0x3A], &table));
    // No character; a byte that is no code; a code that is not allowed there; a blank level-2 kanji.
    assert!(!reads_as_text(&hex("0a 24 6e"), &[], &table));
    assert!(!reads_as_text(&hex("82 a0 41"), &[], &table));
    assert!(!reads_as_text(&hex("82 a0 3a"), &[], &table));
    assert!(!reads_as_text(&hex("e3 c1"), &[], &table));
    assert!(reads_as_text(&hex("31 0e 82 a0"), &PROGRAM_CODES, &table));
}

#[test]
fn a_summary_is_three_fields_shown_as_lines() {
    let table = table();
    let stored = hex("82 a0 00 82 a2 00");
    assert_eq!(decode_summary(&stored, &table), "あ\nい");
    assert_eq!(encode_summary("あ\nい", &table).unwrap(), stored);
    assert_eq!(decode_summary(&hex("00 00"), &table), "");
    assert_eq!(encode_summary("", &table).unwrap(), hex("00 00"));
    assert_eq!(encode_summary("\n\nあ", &table).unwrap(), hex("00 00 82 a0"));
    assert_eq!(message(encode_summary("あ\nい\nう\nえ", &table)), "a summary has 3 lines at most, and this one has 4");
}

#[test]
fn a_pack_counts_its_offsets_from_the_end_of_its_header() {
    // Two entries after a header of 0x18 bytes: 4 bytes at 0x18, 2 at 0x1C.
    let pack = hex("02 00 00 00 18 00 00 00 00 00 00 00 04 00 00 00 04 00 00 00 02 00 00 00 aa bb cc dd ee ff");
    assert_eq!(pack_entries(&pack), Some(vec![0x18..0x1C, 0x1C..0x1E]));
    assert_eq!(pack_entries(&pack[..0x1D]), None);
}

#[test]
fn a_help_page_is_items_of_a_header_and_a_string() {
    // A length of 0x18, then two items: an 8-byte header and あ, an 8-byte header and いう.
    let page = hex("18 00 01 00 11 00 01 00 01 00 82 a0 00 01 00 11 00 0b 00 01 00 82 a2 82 a4 00 00 00");
    let strings = help_strings(&page, 0..page.len()).unwrap();
    assert_eq!(strings, Numbered::from([(10, hex("82 a0")), (21, hex("82 a2 82 a4"))]));
    // A length that does not end where an item does.
    let mut wrong = page.clone();
    wrong[0] = 0x17;
    assert_eq!(help_strings(&wrong, 0..wrong.len()), None);
}

#[test]
fn a_battle_segment_finds_its_strings_through_its_records() {
    // No small or situation entries, two records; the text follows the records.
    let mut segment = hex("00 4f 00 00 00 00 02 00");
    segment.resize(BATTLE_FIRST_TABLE, 0xFF);
    segment.extend(hex("01 00 00 00 05 00 00 00 02 00 00 00 00 00 00 00"));
    let text = segment.len();
    segment.extend(hex("81 75 81 76 00 82 a0 5c 6e 82 a2 00 00 00"));
    let strings = battle_strings(&segment).unwrap();
    assert_eq!(strings.keys().copied().collect::<Vec<_>>(), [text as u32, text as u32 + 5]);
    assert_eq!(strings[&(text as u32 + 5)], hex("82 a0 5c 6e 82 a2"));
    // A record that points into the middle of a string.
    segment[BATTLE_FIRST_TABLE + 4] = 1;
    assert_eq!(battle_strings(&segment), None);
}

#[test]
fn a_library_entry_is_unmasked_and_read_chunk_by_chunk() {
    let mask = |bytes: Vec<u8>| unmask(&bytes); // the mask is its own inverse
    let mut entry = b"ZKANROBO".to_vec();
    entry.extend([0; 8]);
    entry.extend(b"DSIZ\x10\x00\x00\x00DATA\x20\x00\x00\x00");
    entry.extend(b"RBTN\x04\x00\x00\x00");
    entry.extend(hex("82 a0 00 00"));
    entry.extend(b"PRDC\x02\x00\x00\x00");
    entry.extend(hex("82 a2"));
    let mut block = hex("01 00 00 00 10 00 00 00 00 00 00 00");
    block.extend((entry.len() as u32).to_le_bytes());
    block.extend(mask(entry));
    let chunks = library_chunks(&block).unwrap();
    assert_eq!(chunks, [(*b"RBTN", hex("82 a0")), (*b"PRDC", hex("82 a2"))]);
    // 0x00 and 0x5E are left as they are.
    assert_eq!(unmask(&[0x00, 0x5E, 0xDF, 0x1F]), [0x00, 0x5E, 0x81, 0x41]);
}

#[test]
fn library_strings_are_numbered_by_entry_and_field() {
    for (section, fields) in LIBRARY_FIELDS {
        let numbers: BTreeSet<u32> = fields.iter().map(|(_, field, _)| *field).collect();
        assert_eq!(numbers.len(), fields.len(), "{section}");
        assert!(numbers.iter().all(|field| *field < LIBRARY_STRIDE));
    }
    assert_eq!(ADAPTER.note("library-robots", Some(3205)).as_deref(), Some("Entry 320: its description."));
    assert_eq!(ADAPTER.note("library-robots", Some(3208)), None);
    assert!(ADAPTER.note("stg_010-info", None).is_some() && ADAPTER.note("credits", None).is_none());
    assert!(ADAPTER.note("program", Some(SPIRIT_MARKS[0])).is_some() && ADAPTER.note("credits", Some(0)).is_none());
}

#[test]
fn the_limits_a_translator_reads_are_those_a_build_keeps() {
    let limits = |section: &str| ADAPTER.kind_of(section).unwrap().limits;
    let says = |section: &str, numbers: &[usize]| {
        numbers
            .iter()
            .all(|number| limits(section).split(|char: char| !char.is_numeric()).any(|word| word == number.to_string()))
    };
    assert!(says(
        "stg_010",
        &[insert::SCENE_WIDTH, insert::MAP_WIDTH, insert::DIALOGUE_LINES - 1, insert::DIALOGUE_BYTES]
    ));
    assert!(says("stg_010-info", &[insert::CAPTION_WIDTH, insert::CONDITION_WIDTH, insert::CONDITION_LINES]));
    assert!(says("stg_010-info", &[insert::POINT_WIDTH, insert::SYNOPSIS_WIDTH, insert::SYNOPSIS_LINES]));
    assert!(says("stg_010-info", &[SQUAD_BYTES]) && says("program", &[CARD_TITLE_BYTES / 2]));
    assert!(says("battle_267", &[insert::BATTLE_WIDTH, insert::BATTLE_TEXT_LINES, letters::BATTLE_BUFFER - 1]));
    assert!(says("library-robots", &insert::LIBRARY_WIDTHS.map(|(_, width)| width)));
    assert!(says("summary", &[insert::SUMMARY_WIDTH, SUMMARY_LINES]));
    assert!(says("prologue", &[insert::PROLOGUE_WIDTH]));
    assert!(says("places", &[PLACE_FIELD - 1]) && says("squads", &[SQUAD_BYTES, SQUAD_BYTES / 2]));
}

// --- the narrow letters

fn narrow_letters(text: &str) -> letters::Letters {
    letters::Letters::new(&text.chars().collect(), &crate::fonts::Font::built_ins(insert::FONTS), &[0; GLYPH_BYTES])
        .unwrap()
}

#[test]
fn a_letter_is_a_byte_the_game_has_no_use_for() {
    let letters = narrow_letters("Aé9.$ €");
    assert_eq!((letters.byte('A'), letters.byte('9'), letters.byte('.')), (Some(b'A'), Some(0x0B), Some(0x0C)));
    assert_eq!(letters.byte('B'), None);
    let bytes: BTreeSet<u8> = "Aé9.$ €".chars().filter_map(|char| letters.byte(char)).collect();
    assert_eq!(bytes.len(), 7);
    // A code of the drawing loop, the first byte of a two-byte character, or the end of a string.
    let taken = |byte: u8| matches!(byte, 0 | 0x0A | 0x2E..=0x3D | 0x81..=0x9F | 0xE0..=0xFC | b'$' | b'%' | b'\\');
    assert!(bytes.iter().all(|byte| !taken(*byte)));
    // An accented letter keeps its byte whatever else a pack uses.
    assert_eq!(letters.byte('é'), narrow_letters("éàüÀ").byte('é'));
    // Every letter is narrower than a cell, and drawn in proportion to the text's size.
    assert!(
        (8..20).contains(&letters.advance('A', 24))
            && letters.advance('A', 12).abs_diff(letters.advance('A', 24) / 2) <= 1
    );
}

#[test]
fn a_letter_keeps_its_byte_whatever_else_a_pack_uses() {
    // The letters of each language that are not ASCII, and the punctuation it is written with.
    let languages = [
        // western
        "«»ÀÁÂÃÄÅÆÇÈÉÊËÌÍÎÏÐÑÒÓÔÕÖØÙÚÛÜÝÞßàáâãäåæçèéêëìíîïðñòóôõöøùúûüýþÿŒœŸ–—’“”…",
        // spanish
        "¡ª«º»¿ÁÉÍÑÓÚÜáéíñóúü–—’“”…",
        // portuguese
        "ª«º»ÀÁÂÃÇÉÊÍÓÔÕÚàáâãçéêíóôõú–—’“”…",
        // catalan
        "«·»ÀÇÈÉÍÏÒÓÚÜàçèéíïòóúü–—’“”…",
        // german
        "«»ÄÖÜßäöü–—‘’“”„…",
        // french
        "«»ÀÂÆÇÈÉÊËÎÏÔÙÛÜàâæçèéêëîïôùûüÿŒœŸ–—’“”…",
        // italian
        "ª«º»ÀÈÉÌÍÒÓÙÚàèéìíòóùú–—’“”…",
        // nordic
        "«»ÁÄÅÆÉÍÐÖØÚÝÞáäåæéíðöøúýþ–—’“”…",
        // dutch
        "«»ÁÉËÍÏÓÖÚÜáéëíïóöúü–—’“”…",
        // polish
        "«»ÓóĄąĆćĘęŁłŃńŚśŹźŻż–—‘’“”„…",
        // czech slovak
        "«»ÁÄÉÍÓÔÚÝáäéíóôúýČčĎďĚěĹĺĽľŇňŔŕŘřŠšŤťŮůŽž–—‘’“”„…",
        // hungarian
        "«»ÁÉÍÓÖÚÜáéíóöúüŐőŰű–—‘’“”„…",
        // romanian
        "«»ÂÎâîĂăŞşŢţȘșȚț–—‘’“”„…",
        // croatian slovene
        "«»ĆćČčĐđŠšŽž–—‘’“”„…",
        // turkish
        "«»ÂÇÎÖÛÜâçîöûüĞğİıŞş–—’“”…",
        // azeri
        "«»ÇÖÜçöüĞğİıŞşƏə–—’“”…",
        // lithuanian
        "«»ĄąČčĖėĘęĮįŠšŪūŲųŽž–—‘’“”„…",
        // latvian
        "«»ĀāČčĒēĢģĪīĶķĻļŅņŠšŪūŽž–—‘’“”„…",
        // estonian finnish
        "«»ÄÅÕÖÜäåõöüŠšŽž–—‘’“”„…",
        // esperanto
        "«»ĈĉĜĝĤĥĴĵŜŝŬŭ–—’“”…",
        // welsh
        "«»ÁÂÉÊËÎÏÔÛáâéêëîïôûŴŵŶŷ–—’“”…",
        // maltese
        "«»ÀÈÌÒÙàèìòùĊċĠġĦħŻż–—’“”…",
        // albanian
        "«»ÇËçë–—’“”…",
        // russian
        "«»ЁАБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЫЬЭЮЯабвгдежзийклмнопрстуфхцчшщъыьэюяё–—“„…",
        // ukrainian
        "«»ЄІЇАБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩЬЮЯабвгдежзийклмнопрстуфхцчшщьюяєіїҐґ—“„…",
        // belarusian
        "«»ЁІЎАБВГДЕЖЗЙКЛМНОПРСТУФХЦЧШЫЬЭЮЯабвгдежзйклмнопрстуфхцчшыьэюяёіў—“„…",
        // bulgarian
        "«»АБВГДЕЖЗИЙКЛМНОПРСТУФХЦЧШЩЪЬЮЯабвгдежзийклмнопрстуфхцчшщъьюя–—“„…",
        // serbian macedonian
        "«»ЂЃЅЈЉЊЋЌЏАБВГДЕЖЗИКЛМНОПРСТУФХЦЧШабвгдежзиклмнопрстуфхцчшђѓѕјљњћќџ’“„",
        // greek
        "«»ΆΈΉΊΌΎΏΐΑΒΓΔΕΖΗΘΙΚΛΜΝΞΟΠΡΣΤΥΦΧΨΩΪΫάέήίΰαβγδεζηθικλμνξοπρςστυφχψωϊϋόύώ–…",
    ];
    for language in languages {
        let together = letters::assigned(&language.chars().collect());
        let bytes: BTreeSet<u8> = together.values().flatten().copied().collect();
        assert_eq!(bytes.len(), language.chars().count(), "{language}");
        // A later version of a pack may use more letters, or fewer: a saved game has the bytes alone.
        for char in language.chars() {
            assert_eq!(together[&char], letters::assigned(&BTreeSet::from([char]))[&char], "{char}");
        }
    }
    // A character of no language takes a byte the others leave.
    let (alone, with_sign) = (narrow_letters("é"), narrow_letters("©é"));
    assert_eq!(alone.byte('é'), with_sign.byte('é'));
    assert!(with_sign.byte('©').is_some() && with_sign.byte('©') != with_sign.byte('é'));
}

#[test]
fn a_byte_of_a_letter_a_build_does_not_have_is_still_a_letter() {
    // A saved game may hold any of them. A byte that is no letter would be taken for the first half of one
    // of the game's own characters, and the letter after it for the second.
    let every: String = (' '..='~').chain(['é', 'À', 'ß', 'Ж']).collect();
    let bytes = |text: &str| letters::added(&narrow_letters(text), &[], &[], 0x80_0000).unwrap().data;
    let (all, letters) = (bytes(&every), narrow_letters(&every));
    let byte = |char: char| usize::from(letters.byte(char).unwrap());
    let advance = |data: &[u8], char: char| data[0x100 + usize::from(data[byte(char)])];
    for text in ["", "Ae", "АБВ"] {
        let data = bytes(text);
        for char in every.chars() {
            assert!(data[byte(char)] != 0 && advance(&data, char) != 0, "{char} with {text:?}");
        }
        // The bytes the game reads for its own are none of ours.
        assert!((0x81..=0x9F).chain(0xE0..=0xFC).chain(0x2E..=0x3D).chain([0, 0x0A]).all(|byte| data[byte] == 0));
    }
    // One with an accent is drawn as the letter without it, and one there is nothing for as a blank.
    let few = bytes("Ae ");
    assert_eq!((few[byte('é')], few[byte('À')]), (few[byte('e')], few[byte('A')]));
    assert_eq!((few[byte('Ж')], few[byte('?')]), (few[byte(' ')], few[byte(' ')]));
    assert_ne!(all[byte('é')], all[byte('e')]);
}

#[test]
fn a_mark_is_drawn_in_one_cell_and_made_narrower_to_fit() {
    let letters = narrow_letters("SoWm");
    let ink = |cell: [u8; GLYPH_BYTES]| -> Vec<bool> {
        let level = |at: usize| cell[at / 2] >> (4 * (at % 2)) & 0xF;
        (0..GLYPH_SIZE).map(|x| (0..GLYPH_SIZE).any(|y| level(y * GLYPH_SIZE + x) > 0)).collect()
    };
    for mark in ["S", "So"] {
        let columns = ink(letters.cell(mark).unwrap());
        assert!(!columns[0] && !columns[GLYPH_SIZE - 1] && columns.contains(&true), "{mark}");
    }
    assert!(letters.cell("WmWm").is_none());
    assert!(letters.cell("x").is_none());
}

#[test]
fn what_stands_for_a_text_kept_elsewhere_has_no_byte_the_game_reads() {
    for index in 0..letters::SHORT_POINTERS + letters::LONG_POINTERS {
        let short = if index < letters::SHORT_POINTERS { letters::short_pointer(index).to_vec() } else { Vec::new() };
        let long = if index < letters::LONG_POINTERS { letters::pointer(index).to_vec() } else { Vec::new() };
        assert!(short.iter().chain(&long).all(|byte| matches!(byte, 0x1B..=0x1F | 0xA0..=0xDF)));
    }
    assert_eq!((letters::short_pointer(0), letters::short_pointer(127)), ([0x1B, 0xA0], [0x1C, 0xDF]));
    assert_eq!(letters::pointer(letters::LONG_POINTERS - 1), [0x1F, 0xDF, 0xDF]);
}

#[test]
fn a_name_a_saved_game_may_hold_has_the_same_number_in_every_build() {
    use insert::{Elsewhere, Saved};
    let own = BTreeMap::from([(Saved::Pilot(7).place(), b"Own".to_vec()), (Saved::Unit(3).place(), b"Unit".to_vec())]);
    let build = |others: usize, name: Option<&str>| {
        let mut elsewhere = Elsewhere::new(own.clone());
        for number in 0..others {
            elsewhere.fit(format!("a string of the menus, {number}").into_bytes(), 8).unwrap();
        }
        let field = name.map(|name| elsewhere.fit_saved(Saved::Pilot(7), name.as_bytes().to_vec(), 16));
        (field, elsewhere.texts())
    };
    // The bytes a save took from one build lead to the pilot's name in a later one, which keeps more
    // texts elsewhere, or has a name that fits its place, or no longer has the name.
    let saved = build(0, Some("A name of many letters")).0.unwrap();
    let number = (0..letters::LONG_POINTERS).find(|number| letters::pointer(*number)[..] == saved[..]).unwrap();
    let names = [Some("A name of many letters"), Some("Another name of many letters"), Some("Short"), None];
    for (others, name) in [0, 40].into_iter().flat_map(|others| names.map(|name| (others, name))) {
        let (field, texts) = build(others, name);
        assert_eq!(texts[number], name.unwrap_or("Own").as_bytes());
        assert_eq!(field, name.map(|name| if name == "Short" { b"Short".to_vec() } else { saved.clone() }));
        // The others have numbers of their own.
        assert_eq!(texts.iter().filter(|text| !text.is_empty()).count(), others + 2);
    }
    let last_pilot = (PILOTS.end - PILOTS.start) / PILOT_RECORD - 1;
    let parts = [Saved::Part(0), Saved::Part(SQUAD_NAME_PARTS.len() - 1), Saved::MapSquad(0), Saved::MapSquad(327)];
    let records = [Saved::Unit(0), Saved::Unit(UNITS - 1), Saved::Pilot(0), Saved::Pilot(last_pilot)];
    let places: Vec<usize> = parts.into_iter().chain(records).map(Saved::place).collect();
    // These are in saved games: they never change.
    assert_eq!(places, [0, 30, 64, 391, 576, 1382, 1383, 2315]);
    assert_eq!(insert::SAVED_TEXTS, 2316);
}

// --- on the game itself

#[test]
fn the_compressed_blocks_expand_to_the_sizes_the_game_expects() {
    let Some(disc) = game() else { return };
    // The IOP modules: one block that uses up the whole file.
    let modules = disc.read_from("MODULES/MODULE.BN", 0).unwrap();
    let (out, end) = lz_varint::decompress(&modules, 0).unwrap();
    assert_eq!((out.len(), end), (403_360, 183_661));
    // The data lists fill the memory from 0x6D6800 to where a stage's overlay is loaded.
    let lists = lz_varint::decompress(&disc.read_from(DATA_LISTS, 0).unwrap(), 0).unwrap().0;
    assert_eq!(lists.len() as u32, STAGE_BASE - DATA_LISTS_BASE);
    // The font, and the size the program sets aside for it.
    assert_eq!(font(&disc).unwrap().len(), GLYPH_COUNT * GLYPH_BYTES);
    let program = program_file(&disc).unwrap();
    assert_eq!(word(&program, program_offset(0x3F_7D68)), Some(0x13_B000));
    // Every stage block ends where the next starts, give or take the padding to 16.
    let offsets = stage_offsets(&disc).unwrap();
    let stages = disc.read_from(STAGES, 0).unwrap();
    for pair in offsets.windows(2) {
        let end = lz_varint::decompress(&stages, pair[0] as usize).unwrap().1;
        assert_eq!(end.next_multiple_of(16), pair[1] as usize);
    }
}

#[test]
fn the_glyph_table_and_the_font_agree_with_what_was_seen() {
    let Some(disc) = game() else { return };
    let table = looked_up(&disc).unwrap();
    // 229 entries, six codes among them twice.
    assert_eq!(table.len(), 223);
    assert_eq!(table.get(&0x998B), Some(&1012)); // 刹, there with 1012 and then 1053
    assert_eq!(table.get(&0xE3C0), Some(&1059));
    assert!(table.values().all(|glyph| (704..=1248).contains(glyph)));
    // Each looked-up glyph has ink, and so does that of あ; the space has none.
    let ink = |index: usize| glyph(&disc, index).unwrap().iter().flatten().any(|pixel| *pixel != 0);
    assert!(table.values().all(|glyph| ink(*glyph)));
    assert!(ink(glyph_of(0x82A0, &table).unwrap()) && !ink(0));
    assert_eq!(glyph(&disc, 0).unwrap().len(), GLYPH_SIZE);
    assert!(glyph(&disc, GLYPH_COUNT).is_err());
}

#[test]
fn every_body_of_text_has_the_strings_it_was_counted_to_have() {
    let Some(disc) = game() else { return };
    let script = extract(&disc).unwrap();
    let count = |kind: fn(&str) -> bool| -> (usize, usize) {
        let sections: Vec<_> = script.iter().filter(|(section, _)| kind(section)).collect();
        (sections.len(), sections.iter().map(|(_, items)| items.len()).sum())
    };
    // 70,794 lines and choices in 171 stages and 296 in the intermission.
    assert_eq!(count(is_stage_lines), (172, 71_090));
    assert_eq!(count(is_stage_info), (178, 2_113));
    assert_eq!(count(is_battle), (288, 58_740));
    assert_eq!(count(is_data_lists), (1, 3_435));
    assert_eq!(count(is_program), (1, 2_213));
    // Robots: 321 of 7 fields and one reading; characters: 411 of 6; keywords: 52 of 4.
    assert_eq!(count(is_library), (3, 321 * 7 + 1 + 411 * 6 + 52 * 4));
    assert_eq!(count(is_help), (2, 114 + 2_873));
    assert_eq!(count(is_summary), (1, 209));
    assert_eq!(count(is_credits), (1, 149));
    assert_eq!(count(is_prologue), (1, 28));
    assert_eq!(count(is_places), (1, 195));
    assert_eq!(count(is_squads), (1, 104));
    let others = ["map-squads", "messages", "pilots", "terrain"].map(|section| script[section].len());
    assert_eq!(others, [328, 49, 2_452, 83]);
    // The first line of a new game on Rand's route, seen on screen, and its address.
    assert_eq!(
        script["stg_010"][&0x6720],
        "ブレーカー\n「なあ、姉ちゃん…\n　さっきから言ってるだろ？\n　こいつは掘り出し物のお宝だって」"
    );
    // A stage's conditions, filled in with the hero's given name.
    assert!(script["stg_024-info"].values().any(|text| text == "{GIVEN_NAME}の撃墜。"));
    assert_eq!(script["summary"][&0], "");
    assert_eq!(script["program"][&0x33_A9F0], "メモリーカード（ＰＳ２）をチェックしています。");
    // The game's own text has two codes the font cannot draw, both in names in the credits.
    let unmapped: Vec<String> =
        script.values().flat_map(|items| items.values()).flat_map(|text| ADAPTER.unmapped(text)).collect();
    assert_eq!(unmapped, ["FABA", "FAE5"]);
    verify_script(&disc, &script).unwrap();
}

#[test]
fn every_string_of_the_data_lists_is_pointed_at_and_every_record_finds_text() {
    let Some(disc) = game() else { return };
    let lists = lz_varint::decompress(&disc.read_from(DATA_LISTS, 0).unwrap(), 0).unwrap().0;
    let strings = data_list_strings(&lists);
    // Every string after the tables, not only those pointed at.
    let mut all = 0;
    let mut at = DATA_LISTS_STRINGS;
    while at < lists.len() {
        if lists[at] != 0 {
            all += 1;
            at += zero_ended(&lists, at).map_or(lists.len(), <[u8]>::len);
        }
        at += 1;
    }
    assert_eq!((strings.len(), all), (3_435, 3_435));
}

#[test]
fn the_strings_the_program_changes_in_place_are_what_a_build_takes_them_for() {
    let Some(disc) = game() else { return };
    let table = looked_up(&disc).unwrap();
    let program = program_file(&disc).unwrap();
    let text = |offset: u32| decode(zero_ended(&program, offset as usize).unwrap(), Breaks::Byte, &table);
    for (first, copies) in SAME_STRINGS {
        assert!(copies.iter().all(|copy| text(*copy) == text(first)), "{first}");
    }
    for (_, copy, _) in HEROES {
        assert!(!text(copy).is_empty());
    }
    assert_eq!(TWO_BYTE_STRINGS.map(text), ["空", "陸", "水"]);
    assert_eq!(COUNTED_STRINGS.map(|(offset, _)| text(offset)), ["援攻０／０", "０／０", "１．"]);
    for (offset, places) in COUNTED_STRINGS {
        assert!(places.iter().all(|place| text(offset).chars().nth(place / 2).is_some_and(char::is_numeric)));
    }
    assert!(RATED_ROWS.iter().all(|row| text(*row) == "空　陸　海　宇"));
    assert!(OVER_BLANKS.iter().all(|offset| text(*offset).ends_with("（　　　）")));
    assert_eq!((text(TERRAIN_MARKS), text(NUMBER_AND_TERRAIN)), ("一一一".into(), "【　　／一一一】".into()));
    // Sixteen or seventeen marks, on a line or two.
    let marks = SPIRIT_MARKS.map(|offset| text(offset).chars().filter(|char| *char != '\n').count());
    assert_eq!(marks, [16, 16, 17, 17, 16, 16]);
    // The texts the code makes.
    let strings = program_strings(&program, &table);
    let made = MADE_IN_CODE.map(|places| decode(&strings[&places[0]], Breaks::Byte, &table));
    let expected = [
        "空専用",
        "陸専用",
        "格闘武器（　　）",
        "射撃武器（　　）",
        "合体・",
        "合体攻撃武器",
        "通常武器",
        "サイズ補正無視",
        "バリア貫通",
    ];
    assert_eq!(made, expected);
    // What the names of squads are made of. Those of one character have room for the three bytes that stand
    // for a text kept elsewhere, and the zero after them.
    let parts: Vec<String> = SQUAD_NAME_PARTS.into_iter().map(text).collect();
    assert_eq!(parts[..6], ["Ｚ", "Ｚ", "Ｚ", "小隊", "小隊", "隊"]);
    for part in SQUAD_NAME_PARTS.map(|part| part as usize) {
        let own = zero_ended(&program, part).unwrap().len();
        assert!(own > 3 || program[part + own..part + 8].iter().all(|byte| *byte == 0), "{part}");
    }
    assert_eq!(CARD_TITLES.map(text), ["スーパーロボット大戦Ｚシステムデータ", "スーパーロボット大戦Ｚステージデータ"]);
    for title in CARD_TITLES.map(|title| title as usize) {
        let own = zero_ended(&program, title).unwrap().len();
        assert!(program[title + own..=title + CARD_TITLE_BYTES].iter().all(|byte| *byte == 0));
    }
    // The cells of the font for the marks are free.
    let sheet = font(&disc).unwrap();
    for code in FREE_CODES.into_iter().flatten() {
        let glyph = glyph_of(code, &table).unwrap() * GLYPH_BYTES;
        assert!(character(code).is_none() && sheet[glyph..glyph + GLYPH_BYTES].iter().all(|byte| *byte == 0));
    }
}

#[test]
fn the_names_of_squads_and_the_conditions_keep_to_the_sizes_a_build_gives_them() {
    let Some(disc) = game() else { return };
    let table = looked_up(&disc).unwrap();
    let script = extract(&disc).unwrap();
    let longest = |section: &str| script[section].values().map(|name| 2 * name.chars().count()).max();
    assert_eq!((longest("squads"), longest("map-squads")), (Some(20), Some(SQUAD_BYTES)));
    let (mut names, mut on_maps) = (Vec::new(), 0);
    // How many conditions of an SR point have one line, two and three.
    let mut points = [0; insert::CONDITION_LINES];
    for overlay in overlays(&disc).unwrap().iter() {
        let StageStrings { info, kinds, .. } = stage_strings(overlay, &table);
        // The names the stage's commands give: a name that a squad on the map has as well is in `map-squads`.
        for command in (OVERLAY_HEADER..overlay.image.len() - 11).step_by(4) {
            if word(&overlay.image, command) != Some(NAME_SQUAD) {
                continue;
            }
            let Some(offset) = word(&overlay.image, command + 8).unwrap().checked_sub(STAGE_BASE) else { continue };
            match info.get(&offset) {
                Some(name) => {
                    assert_eq!(kinds[&offset], Info::Squad);
                    names.push(name.len());
                }
                None => on_maps += usize::from(pointed_squads(overlay).contains(&offset)),
            }
        }
        for (offset, _) in kinds.iter().filter(|(_, kind)| **kind == Info::Point) {
            points[info[offset].iter().filter(|byte| **byte == LINE).count()] += 1;
        }
    }
    println!("SR points: {points:?}");
    assert!(points[1] > 30 && points[2] == 1);
    assert_eq!((names.len(), on_maps), (10, 7));
    assert!(names.iter().all(|name| *name <= SQUAD_BYTES));
    // Each unit has its number first in its record, and a name with room for what stands for another.
    let lists = lz_varint::decompress(&disc.read_from(DATA_LISTS, 0).unwrap(), 0).unwrap().0;
    let units = unit_names(&lists);
    assert_eq!((units.len(), units.values().max()), (348, Some(&(UNITS - 1))));
    assert!(units.keys().all(|name| zero_ended(&lists, *name as usize).unwrap().len() > 3));
    assert!((0..UNITS).all(|unit| word(&lists, UNIT_TABLE + unit * UNIT_RECORD) == Some(unit as u32)));
}

#[test]
fn a_choice_has_a_line_for_each_answer_its_record_counts_after_the_question() {
    let Some(disc) = game() else { return };
    let table = looked_up(&disc).unwrap();
    let mut found = Vec::new();
    for overlay in overlays(&disc).unwrap().iter() {
        let StageStrings { lines, .. } = stage_strings(overlay, &table);
        let at = |offset: usize| word(&overlay.image, offset).unwrap_or(0);
        for record in (OVERLAY_HEADER..overlay.image.len() - RECORD_SIZE).step_by(RECORD_ALIGNMENT) {
            let line = at(record + RECORD_TEXT).checked_sub(STAGE_BASE).and_then(|offset| lines.get(&offset));
            if let Some(line) = line.filter(|_| CHOICE_KINDS.contains(&at(record))) {
                let breaks = line.iter().filter(|byte| **byte == LINE).count();
                // Who chooses is on a line before the question, but for the stage the makers tried things in.
                let before = if overlay.name == "stg_901" { 1 } else { 2 };
                assert_eq!(breaks + 1, before + at(record + RECORD_TEXT + 4) as usize);
                found.push(at(record));
            }
        }
    }
    let of_kind = |kind: u32| found.iter().filter(|found| **found == kind).count();
    assert_eq!(CHOICE_KINDS.map(of_kind), [4, 10, 5]);
}

#[test]
fn every_name_a_saved_game_may_hold_is_there_when_a_pack_does_not_have_it() {
    use insert::Saved;
    let Some(disc) = game() else { return };
    let strings = strings(&disc).unwrap();
    let lists = lz_varint::decompress(&disc.read_from(DATA_LISTS, 0).unwrap(), 0).unwrap().0;
    let units = unit_names(&lists);
    let names = insert::own_saved_names(&strings, &units);
    let count = |places: std::ops::Range<usize>| names.range(places).count();
    let (squads, first_unit, first_pilot) =
        (Saved::MapSquad(0).place(), Saved::Unit(0).place(), Saved::Pilot(0).place());
    let own = |section: &str| &strings.sections[section].1;
    assert_eq!(count(0..squads), SQUAD_NAME_PARTS.len());
    assert_eq!(count(squads..first_unit), own(MAP_SQUADS_SECTION).len());
    let in_script = units.keys().filter(|number| own(DATA_LISTS_SECTION).contains_key(number)).count();
    assert_eq!(count(first_unit..first_pilot), in_script);
    let in_lists = own(PILOTS_SECTION).keys().filter(|number| *number % PILOT_STRIDE == 0).count();
    assert_eq!(count(first_pilot..insert::SAVED_TEXTS), in_lists);
    assert!(names.values().all(|name| !name.is_empty()));
    // What stands for a unit's name takes three bytes, in the room of the game's own.
    let shortest = units.keys().filter_map(|number| own(DATA_LISTS_SECTION).get(number)).map(Vec::len).min();
    assert!(shortest >= Some(3));
}

#[test]
fn a_string_that_is_no_longer_in_the_script_may_stay_in_a_pack_unchanged() {
    // Versions of ventris that could only extract this game had 41 strings more in its script.
    let Some(disc) = game() else { return };
    let output = std::env::temp_dir().join("ventris-srwz-withdrawn.iso");
    let build = |number: u32, text: &str, first: &str| {
        let strings = BTreeMap::from([(number, text.to_string()), (SAME_STRINGS[0].0, first.to_string())]);
        // The second string is refused whatever the first is, so that no image is written.
        let refused = BTreeMap::from([(0, "A squad with a name of many letters".to_string())]);
        let library = BTreeMap::from([(4000, "Rand Travis".to_string())]);
        let sections = [("program", strings), ("squads", refused), ("library-characters", library)];
        let script: Script = sections.into_iter().map(|(section, strings)| (section.to_string(), strings)).collect();
        let said = message(insert::build(&disc, &script, &output, &BuildOptions::default()));
        assert!(said.contains("string squads.000") && !output.exists(), "{said}");
        said
    };
    for (number, text) in [(3_247_208, "０００"), (3_388_480, "ランド"), (3_400_448, "ランド・トラビス")]
    {
        assert!(!build(number, text, "Rand").contains("program."), "{number}");
    }
    // The hero's name, which is there many times, may be translated in each.
    assert!(!build(3_388_480, "Rand", "Rand").contains("program."));
    assert!(build(3_388_480, "Randy", "Rand").contains("string program.3388480 is a copy of program.3372800"));
    assert!(build(3_247_208, "000", "Rand").contains("string program.3247208 is not for a translation"));
    // His full name, which the library has too.
    assert!(!build(3_400_448, "Rand Travis", "Rand").contains("program."));
    assert!(build(3_400_448, "Rand", "Rand").contains("string program.3400448 is a copy of library-characters.4000"));
}

#[test]
fn a_build_says_which_strings_do_not_fit_and_why() {
    let Some(disc) = game() else { return };
    let mut script = Script::new();
    let mut set = |section: &str, number: u32, text: &str| {
        script.entry(section.to_string()).or_default().insert(number, text.to_string());
    };
    set("program", SPIRIT_MARKS[0], "Va So");
    set("program", COUNTED_STRINGS[0].0, "Support 1/0");
    set("program", NUMBER_AND_TERRAIN, "[--/---]");
    set("program", SAME_STRINGS[0].0, "Maximilian");
    set("flow-info", CHART_NUMBER, "Episode");
    set("squads", 0, "A squad with a name of many letters");
    set("battle_267", 13_412, &"I will show you how I fight! ".repeat(6));
    // A size of its own in text that is fitted to a box: by name and by number, smaller and larger, on the
    // line of the speaker, and one no byte holds. Then the byte of such a tag alone, and that of a line break.
    set("battle_267", 13443, &format!("{{ADVANCE:40}}{}", "あ".repeat(10)));
    set("battle_267", 13482, &format!("{{34:40}}あ\n{}", "あ".repeat(8)));
    set("battle_267", 13521, &format!("{{WIDTH:08}}{{ADVANCE:08}}{}", "I will fight! ".repeat(11)));
    set("battle_267", 13_574, "{ADVANCE:4040404040404040}{SQUAD_NAME}");
    set("battle_267", 13_611, "{34}{40}ああああああああああ");
    set("stg_010", 17_696, "{ADVANCE:40}Geraba\n\"ああああああああああ\"");
    set("program", 3_368_456, "OK{2E}and more");
    // A tag whose value is the byte that ends a string, where the game's own string has it, though written with
    // a space, and where not.
    set("program", 3_390_176, "{31: 00}Normal play, new or repeat");
    set("program", 3_390_864, "{31:00}Back");
    // The SR point's condition; a squad's name that a stage's own command gives; a glossary term, whose
    // lines stay as they are; a question with one answer of its two.
    set("stg_024-info", 116_800, "Win\nwithin\nnine\nturns.");
    set("stg_033-info", 100_696, "The Roof of the whole of Yapan");
    set("stg_001-info", 32_432, "Glory Star");
    set("stg_030a", 30_912, "{HERO}\n\"What now?\"\n\"Join Sara's team\"");
    set("program", OVER_BLANKS[0], "Map weapon");
    set("program", OVER_BLANKS[1], "Charge weapon (　　　)");
    // Titles that the console's own browser shows.
    set("program", 3_387_664, "Super Robot Wars Z System Data");
    set("program", 3_388_304, "Étoile");
    let output = std::env::temp_dir().join("ventris-srwz-refused.iso");
    let said = message(insert::build(&disc, &script, &output, &BuildOptions::default()));
    assert!(!output.exists());
    println!("{said}");
    for (name, why) in [
        ("program.3424176", "must have 16 marks, with a space between them, and has 2"),
        ("program.3417880", "must have the digits ００"),
        ("program.3426320", "must have the two wide blanks"),
        ("program.3372800", "takes 10 bytes, and there is room for 7: shorten it"),
        ("flow-info.73392", "must end with ００"),
        ("squads.000", "takes 35 bytes, and there is room for 22: shorten it"),
        ("battle_267.13443", "has {ADVANCE:40}, and lines are fitted to the size the game draws them in"),
        ("battle_267.13482", "has {34:40}, and lines are fitted"),
        ("battle_267.13521", "has {WIDTH:08}, and lines are fitted"),
        ("battle_267.13574", "has {ADVANCE:4040404040404040}, and lines are fitted"),
        ("battle_267.13611", "has the tag {34}, a byte alone"),
        ("stg_010.17696", "has {ADVANCE:40}, and lines are fitted"),
        ("program.3368456", "has the tag {2E}, a byte alone"),
        ("program.3390864", "has {31:00}, whose zero byte ends the string"),
        ("stg_024-info.116800", "takes 4 lines, and the condition of the SR point shows 3: shorten it"),
        ("stg_033-info.100696", "takes 30 bytes, and there is room for 22: shorten it"),
        ("stg_001.34000", "links to '"),
        ("stg_030a.30912", "has 3 lines, and must have the 4 of the game's own"),
        ("program.3429568", "must end with three wide blanks in brackets, （　　　）"),
        ("program.3387664", "is 30 characters, and there is room for 19: shorten it"),
        ("program.3388304", "has 'É'"),
        ("battle_267.13412", "and the battle band shows 2: shorten it"),
    ] {
        assert!(
            said.lines().any(|line| line.contains(&format!("string {name}")) && line.contains(why)),
            "{name}\n{said}"
        );
    }
    for name in ["program.3429600", "program.3390176"] {
        assert!(!said.contains(name), "{name}\n{said}");
    }
}

#[test]
fn a_build_takes_no_more_of_the_games_memory_than_it_can_spare() {
    // The memory the game hands out starts at 0x789D00, and a build may take a megabyte of it.
    assert_eq!(insert::memory_taken(0x78_9D00).unwrap(), 0);
    assert_eq!(insert::memory_taken(0x88_9D00).unwrap(), 1_048_576);
    let said = message(insert::memory_taken(0x88_9E00));
    assert!(said.contains("takes 1048832 bytes") && said.contains("256 more than the 1048576"), "{said}");
}

#[test]
fn a_changed_string_is_refused_by_the_round_trip() {
    let Some(disc) = game() else { return };
    let mut script = extract(&disc).unwrap();
    script.get_mut("stg_010").unwrap().insert(0x6720, "ブレーカー".to_string());
    assert_eq!(
        verify_script(&disc, &script).unwrap_err().to_string(),
        "string stg_010.26400 does not survive a round trip through its script file"
    );
    let mut script = Script::new();
    script.insert("stg_999".to_string(), BTreeMap::new());
    assert_eq!(verify_script(&disc, &script).unwrap_err().to_string(), "stg_999 is not a part of this game's script");
}

// --- the stages, on an overlay made up here

const LUI_AT: u32 = 0x0F << 26;
const ADDIU_AT: u32 = 0x09 << 26;
const SW_AT: u32 = 0x2B << 26;

fn lui(target: u32, high: u32) -> u32 {
    LUI_AT | target << 16 | high
}

fn addiu(target: u32, source: u32, low: u32) -> u32 {
    ADDIU_AT | source << 21 | target << 16 | low
}

fn sw(value: u32, base: u32, low: u32) -> u32 {
    SW_AT | base << 21 | value << 16 | low
}

/// The address an offset of an overlay is loaded at.
fn loaded(offset: usize) -> u32 {
    STAGE_BASE + offset as u32
}

fn put(image: &mut [u8], offset: usize, words: &[u32]) {
    for (index, word) in words.iter().enumerate() {
        image[offset + 4 * index..offset + 4 * index + 4].copy_from_slice(&word.to_le_bytes());
    }
}

/// A stage's overlay: code that stores the addresses of three conditions, then records of each kind,
/// some that hold together and some that do not, a glossary entry, the conditions' lists and the
/// strings, each a kana after a zero byte.
fn made_up_overlay() -> Overlay {
    let mut image = vec![0u8; 0x400];
    image[OVERLAY_NAME..OVERLAY_NAME + 11].copy_from_slice(b"stg_999.bin");
    put(&mut image, OVERLAY_CODE_SIZE, &[0x100]);
    // The code: $8 = 0x590000; each slot gets the address of a list.
    let mut code = vec![lui(8, 0x59)];
    for (slot, list) in [(0x52B0, 0x200), (0x52B8, 0x210), (0x52C0, 0x220), (0x52C8, 0x230)] {
        let address = loaded(list);
        code.extend([lui(9, address >> 16), addiu(9, 9, address & 0xFFFF), sw(9, 8, slot)]);
    }
    put(&mut image, OVERLAY_HEADER, &code);
    // The records: kind, three numbers, the text's address, then what follows it, a link, a zero.
    put(&mut image, 0x100, &[0, 1, 1, 1, loaded(0x280), 0, 0, 0]); // a line
    put(&mut image, 0x120, &[0, 1, 0, 1, loaded(0x290), 0, 0, 0]); // no window: not a line
    put(&mut image, 0x140, &[10, 1, 1, 1, loaded(0x2A0), 2, 0, 0]); // a choice of two
    put(&mut image, 0x160, &[16, 0, 0, 0, loaded(0x2B0), 0, 0, 0]); // a caption
    put(&mut image, 0x180, &[1, 1, 1, 1, loaded(0x2C0), 0, loaded(0x1C0), 0]); // a line with a link
    put(&mut image, 0x1A0, &[0, 1, 1, 1, loaded(0x342), 0, 0, 0]); // text that is not after a zero
    // The link: a list of one glossary entry, its four fields.
    put(&mut image, 0x1C0, &[loaded(0x1D0), 1]);
    put(&mut image, 0x1D0, &[loaded(0x1E0)]);
    put(&mut image, 0x1E0, &[loaded(0x2D0), loaded(0x2E0), loaded(0x2F0), loaded(0x300)]);
    // The conditions: one string in each list, the lists ending with a zero.
    put(&mut image, 0x200, &[loaded(0x310)]);
    put(&mut image, 0x210, &[loaded(0x320)]);
    put(&mut image, 0x220, &[loaded(0x330)]);
    // あ い う え お か き く け こ さ し, then すせ, pointed at in its middle.
    let kana = [0xA0, 0xA2, 0xA4, 0xA6, 0xA8, 0xA9, 0xAB, 0xAD, 0xAF, 0xB1, 0xB3, 0xB5];
    for (index, trail) in kana.into_iter().enumerate() {
        image[0x280 + 16 * index..0x282 + 16 * index].copy_from_slice(&[0x82, trail]);
    }
    image[0x340..0x344].copy_from_slice(&[0x82, 0xB7, 0x82, 0xB9]);
    Overlay { name: "stg_999".to_string(), image }
}

#[test]
fn a_stages_lines_and_choices_are_the_records_that_hold_together() {
    let StageStrings { lines, .. } = stage_strings(&made_up_overlay(), &table());
    let kana = |trail: u8| vec![0x82, trail];
    assert_eq!(lines, BTreeMap::from([(0x280, kana(0xA0)), (0x2A0, kana(0xA4)), (0x2C0, kana(0xA8))]));
}

#[test]
fn a_stages_captions_glossary_entries_and_conditions_are_its_other_strings() {
    let StageStrings { info, .. } = stage_strings(&made_up_overlay(), &table());
    let offsets: Vec<u32> = info.keys().copied().collect();
    // What a record that is no line points at; the caption; the glossary entry's term, series and two
    // descriptions; three conditions.
    assert_eq!(offsets, [0x290, 0x2B0, 0x2D0, 0x2E0, 0x2F0, 0x300, 0x310, 0x320, 0x330]);
}

#[test]
fn what_an_overlays_code_stores_is_known_until_it_returns() {
    let mut image = vec![0u8; 0x100];
    let code = [
        lui(8, 0x59),
        addiu(9, 0, 5),
        sw(9, 8, 0x52B0),
        sw(0, 8, 0x52B4), // a zero, from $0
        RETURN,
        sw(9, 8, 0x52B8), // after the return, $8 is not known
    ];
    put(&mut image, OVERLAY_HEADER, &code);
    let stored = stores(&image, 0x100);
    assert_eq!(stored, HashMap::from([(0x59_52B0, 5), (0x59_52B4, 0)]));
}
