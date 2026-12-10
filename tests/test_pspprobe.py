"""Unit tests for the PPSSPP workbench probe driver (no emulator required)."""

from pathlib import Path

import pytest

from ventris_workbench import pspprobe
from ventris_workbench.ps2probe import ProbeError


def test_parse_dump_named_and_explicit() -> None:
    assert pspprobe.parse_dump("ram@300") == (300, "ram", 0x08800000, 0x01800000)
    assert pspprobe.parse_dump("VRAM@120") == (120, "vram", 0x04000000, 0x00200000)
    assert pspprobe.parse_dump("scratch@0") == (0, "scratch", 0x00010000, 0x00004000)
    assert pspprobe.parse_dump("08804000:1000@60") == (60, "08804000", 0x08804000, 0x1000)


@pytest.mark.parametrize("bad", ["ram", "ram@abc", "08800000@10", "08800000:0@10"])
def test_parse_dump_rejects_invalid(bad: str) -> None:
    with pytest.raises(ProbeError):
        pspprobe.parse_dump(bad)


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


def test_run_rejects_missing_game(tmp_path: Path) -> None:
    with pytest.raises(pspprobe.PpssppError, match="game image not found"):
        pspprobe.run(tmp_path / "missing.iso", tmp_path / "out", pspprobe.Plan(frames=10))
