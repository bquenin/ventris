use std::collections::{BTreeMap, HashMap};

use super::*;
use crate::adapter::Adapter;
use crate::conformance;
use crate::fonts::{self, Font};
use crate::testing::game;

#[test]
fn codec_round_trips_ascii_sjis_cp932_extra_and_control_bytes() {
    let samples: &[&[u8]] = &[
        b"Continue",
        b"#c881New Game (Test!)",
        // 続きから (SJIS) + Ⅰ (CP932 row 13) + 咆哮 (extra kanji) + 髙 (IBM ext)
        &[0x91, 0xB1, 0x82, 0xAB, 0x82, 0xA9, 0x82, 0xE7, 0x87, 0x54, 0x99, 0x85, 0x99, 0x87, 0xFB, 0xFC],
        // Control byte 0x02 + newline + ASCII
        b"\x02Line 1\nLine 2",
        // Literal byte-tag lookalikes and ordinary braces must round-trip losslessly
        b"{B:41} and {B:7B} and {B:nothex} and {RUN} and {B:unclosed",
    ];
    let empty = HashMap::new();
    for &raw in samples {
        let decoded = codec::decode(raw);
        let reencoded = codec::encode(&decoded, &empty).unwrap();
        assert_eq!(reencoded, raw, "round-trip failed for {decoded:?}");
    }
}

#[test]
fn sjis_glyph_index_round_trip_matches_game_formula() {
    // 0x8140 ('　') -> 0, 0x8141 ('、') -> 1, 0x889F ('亜') -> 1410
    assert_eq!(font::sjis_to_glyph_index(0x8140), Some(0));
    assert_eq!(font::sjis_to_glyph_index(0x8141), Some(1));
    assert_eq!(font::sjis_to_glyph_index(0x889F), Some(1410));
    for idx in [0usize, 1, 93, 94, 692, 1128, 1410, 4388] {
        let code = font::glyph_index_to_sjis(idx).unwrap();
        assert_eq!(font::sjis_to_glyph_index(code), Some(idx));
    }
}

#[test]
fn conformance_and_custom_glyph_build_on_the_real_game() {
    let Some(path) = game(ID) else {
        return;
    };
    let (image, sha1) = psp::PLATFORM.open(&path).unwrap();
    assert_eq!(sha1, ROM_SHA1);

    // Full contract conformance: extract, verify round-trip, byte-for-byte unchanged build,
    // all TextKind trials, and refusal checks.
    let dir = tempfile::tempdir().unwrap();
    let lines = conformance::check(&ADAPTER, &image, &sha1, dir.path()).unwrap();
    for line in &lines {
        println!("{line}");
    }

    // Also test inserting accented Latin (French) to exercise custom glyph injection in CHR.BIN[1].
    let out = dir.path().join("custom.iso");
    let mut texts = Script::new();
    texts.insert(
        "dat-17".into(),
        BTreeMap::from([(0, " Continuer — État".into()), (1, " Nouvelle partie (Café œil)".into())]),
    );
    texts.insert("bev-341".into(), BTreeMap::from([(2, "Évacuez la zone immédiatement !".into())]));
    let pack = Pack::of(texts);
    let options = BuildOptions {
        fonts: ADAPTER.fonts().iter().map(|n| Font::BuiltIn(fonts::built_in(n).unwrap())).collect(),
        ..BuildOptions::default()
    };
    let built = ADAPTER.build(&image, &pack, &out, &options).unwrap();
    assert!(built.summary.iter().any(|l| l.starts_with("DAT.BIN:")));
    assert!(built.summary.iter().any(|l| l.starts_with("BEV.BIN:")));
    assert!(built.summary.iter().any(|l| l.starts_with("CHR.BIN:")));

    // Verify ship name limit is enforced cleanly.
    let mut bad_texts = Script::new();
    bad_texts.insert("ships-28".into(), BTreeMap::from([(0, "A Ship Name Far Exceeding Twenty Four Bytes".into())]));
    let bad_pack = Pack::of(bad_texts);
    let err = match ADAPTER.build(&image, &bad_pack, &dir.path().join("bad.iso"), &options) {
        Err(err) => err,
        Ok(_) => panic!("expected ship name length refusal"),
    };
    assert!(err.to_string().contains("limit is 24 bytes"), "unexpected error: {err}");
}
