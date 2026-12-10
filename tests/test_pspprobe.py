"""Unit tests for the PPSSPP workbench probe driver (no emulator required)."""

from pathlib import Path

import pytest

from ventris_workbench import pspprobe
from ventris_workbench.ps2probe import ProbeError, button_changes


def test_parse_dump_named_and_explicit() -> None:
    assert pspprobe.parse_dump("ram@300") == (300, "ram", 0x08800000, 0x01800000)
    assert pspprobe.parse_dump("VRAM@120") == (120, "vram", 0x04000000, 0x00200000)
    assert pspprobe.parse_dump("scratch@0") == (0, "scratch", 0x00010000, 0x00004000)
    assert pspprobe.parse_dump("08804000:1000@60") == (60, "08804000", 0x08804000, 0x1000)


@pytest.mark.parametrize("bad", ["ram", "ram@abc", "08800000@10", "08800000:0@10"])
def test_parse_dump_rejects_invalid(bad: str) -> None:
    with pytest.raises(ProbeError):
        pspprobe.parse_dump(bad)


def test_plan_dumps_disambiguates_colliding_lengths_and_rejects_duplicates() -> None:
    planned = pspprobe._plan_dumps(["08804000:10@60", "08804000:20@60", "ram@60"])
    assert planned[60] == [
        ("08804000-10", 0x08804000, 0x10),
        ("08804000-20", 0x08804000, 0x20),
        ("ram", 0x08800000, 0x01800000),
    ]
    with pytest.raises(ProbeError, match="duplicate dump"):
        pspprobe._plan_dumps(["08804000:10@60", "08804000:10@60"])


def test_merge_watch_ranges_inclusive_and_union_overlap(tmp_path: Path) -> None:
    # Single inclusive range includes its last byte.
    assert pspprobe._merge_watch_ranges([(0x09000000, 0x09000004)], []) == [(0x09000000, 5, True, False)]
    # Overlapping read/write ranges union into one RW watch so cross-boundary accesses never miss.
    assert pspprobe._merge_watch_ranges([(0x09000001, 0x09000002)], [(0x09000000, 0x09000003)]) == [
        (0x09000000, 4, True, True)
    ]
    # Distant read and write ranges stay separate.
    assert pspprobe._merge_watch_ranges([(0x09000000, 0x09000003)], [(0x09000100, 0x09000103)]) == [
        (0x09000000, 4, True, False),
        (0x09000100, 4, False, True),
    ]
    # VRAM ranges ending at the 2 MiB mirror boundary serialize at the top mirror (ending at 0x04800000)
    # so PPSSPP's NotCached(end) does not wrap back to 0x04000000.
    assert pspprobe._merge_watch_ranges([(0x04700000, 0x047FFFFF)], []) == [(0x04700000, 0x00100000, True, False)]
    assert pspprobe._merge_watch_ranges([(0x04000000, 0x041FFFFF)], []) == [(0x04600000, 0x00200000, True, False)]
    # _write_hits filters back to requested ranges while keeping cross-boundary and aliased hits.
    out = tmp_path / "reads.txt"
    hits = [
        {"hit": {"kind": "memory", "access": "read", "pc": 0x08810000, "address": 0x09000000, "size": 4, "source": ""}},
        {"hit": {"kind": "memory", "access": "read", "pc": 0x08810004, "address": 0x09000000, "size": 1, "source": ""}},
        {"hit": {"kind": "memory", "access": "read", "pc": 0x08810008, "address": 0x49000001, "size": 2, "source": ""}},
    ]
    pspprobe._write_hits(out, hits, "read", ranges=[(0x09000001, 0x09000002)])
    text = out.read_text(encoding="utf-8")
    assert "08810000" in text and "08810004" not in text
    assert "08810008" in text and "49000001" in text


def test_mash_expansion_clamped_to_frames() -> None:
    changes = button_changes(["0:mash:start", "1000000000000:none"], 60, names=pspprobe.BUTTONS)
    assert changes and max(changes) < 60


def test_write_hits_marks_incomplete_when_events_dropped(tmp_path: Path) -> None:
    out = tmp_path / "reads.txt"
    hits = [{"hit": {"kind": "memory", "access": "read", "pc": 0x08810000, "address": 0x09000000, "source": ""}}]
    pspprobe._write_hits(out, hits, "read", missed=12)
    text = out.read_text(encoding="utf-8")
    assert "INCOMPLETE: 12 breakpoint event(s) dropped" in text
    pspprobe._write_hits(out, [], "read", incomplete_reason="VRAM mirror boundary")
    text2 = out.read_text(encoding="utf-8")
    assert "0 delivered; INCOMPLETE: VRAM mirror boundary" in text2


def test_normalize_button() -> None:
    assert pspprobe._normalize_button("CROSS") == "cross"
    assert pspprobe._normalize_button("l") == "ltrigger"
    assert pspprobe._normalize_button("r1") == "rtrigger"
    with pytest.raises(ProbeError):
        pspprobe._normalize_button("z")


def test_resolve_save_path() -> None:
    out = Path("work/wg2p/run")
    assert pspprobe._resolve_save_path("title.ppst", out) == Path("work/wg2p/title.ppst")
    assert pspprobe._resolve_save_path("work/wg2p/title.ppst", out) == Path("work/wg2p/title.ppst")


def test_run_rejects_missing_game_and_bad_timeout(tmp_path: Path) -> None:
    with pytest.raises(pspprobe.PpssppError, match="game image not found"):
        pspprobe.run(tmp_path / "missing.iso", tmp_path / "out", pspprobe.Plan(frames=10))
    with pytest.raises(ProbeError, match="timeout must be positive"):
        pspprobe.run(tmp_path / "missing.iso", tmp_path / "out", pspprobe.Plan(frames=10), timeout=0)


def test_run_rejects_non_ir_cpu_with_vram_boundary_watch(tmp_path: Path) -> None:
    game = tmp_path / "game.iso"
    game.write_bytes(b"\x00" * 2048)
    emu = tmp_path / "PPSSPPHeadless"
    emu.write_bytes(b"")
    for bad_cpu in ("jit", "jit-ir", "interpreter"):
        plan = pspprobe.Plan(frames=10, reads=["04000000-041fffff"], cpu=bad_cpu)
        with pytest.raises(ProbeError, match="require --cpu ir"):
            pspprobe.run(game, tmp_path / "out", plan, emulator=emu)
