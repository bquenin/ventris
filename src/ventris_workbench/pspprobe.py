"""Run a PlayStation Portable game in PPSSPPHeadless with scripted input and record what it does.

This is the PSP counterpart of ``ps1probe`` and ``dsprobe``: the workbench starts ``PPSSPPHeadless``
with no window and its built-in WebSocket debugger (``--debugger=PORT``), drives it over the
``debugger.ppsspp.org`` JSON protocol (using only Python's standard library), takes screenshots,
dumps memory and registers, records non-blocking memory/execution watches, saves and loads states,
and quits at the last frame.

The emulator binary is found through the ``PPSSPP`` environment variable (or ``--emulator``).
No BIOS is needed: PPSSPP emulates the PSP kernel in HLE.
"""

from __future__ import annotations

import base64
import contextlib
import hashlib
import json
import os
import socket
import struct
import subprocess
import tempfile
import time
from collections import defaultdict
from dataclasses import dataclass, field
from pathlib import Path

from ventris_workbench import __version__
from ventris_workbench.ps2probe import (
    Poke,
    ProbeError,
    button_changes,
    parse_number,
    parse_poke,
    parse_range,
    parse_save,
)

EMULATOR_VARIABLE = "PPSSPP"
WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
WS_SUBPROTOCOL = "debugger.ppsspp.org"
FRAME_US = 1_000_000.0 / 59.94005994  # PSP display refresh (~16683.33 us/frame)
READ_CHUNK = 0x100000  # 1 MiB per memory.read request

BUTTONS = (
    "cross",
    "circle",
    "triangle",
    "square",
    "up",
    "down",
    "left",
    "right",
    "start",
    "select",
    "ltrigger",
    "rtrigger",
    "home",
)
BUTTON_ALIASES = {"l": "ltrigger", "r": "rtrigger", "l1": "ltrigger", "r1": "rtrigger"}

# Named memory regions: (start address, length).
MEMORIES = {
    "ram": (0x08800000, 0x01800000),  # 24 MiB user RAM
    "vram": (0x04000000, 0x00200000),  # 2 MiB VRAM
    "scratch": (0x00010000, 0x00004000),  # 16 KiB scratchpad
}


class PpssppError(Exception):
    """PPSSPPHeadless could not be started, or the WebSocket session failed."""


@dataclass
class Plan:
    """What to do during a run. Frame numbers count from frame 0 at the start of the probe."""

    frames: int = 600
    input: list[str] = field(default_factory=list)
    shots: list[int] = field(default_factory=list)
    dumps: list[str] = field(default_factory=list)
    registers: list[int] = field(default_factory=list)
    reads: list[str] = field(default_factory=list)
    writes: list[str] = field(default_factory=list)
    exec: list[str] = field(default_factory=list)
    trace_from: int = 0
    state: Path | None = None
    save: str = ""
    pokes: list[str] = field(default_factory=list)
    graphics: str = "software"
    cpu: str = ""  # empty: jit (or jit-ir when memory watches are set)
    real_time: bool = False


def parse_dump(text: str) -> tuple[int, str, int, int]:
    """``WHAT@FRAME``: ``ram``, ``vram``, ``scratch``, or ``ADDRESS:LENGTH`` in hex."""
    what, at, frame = text.rpartition("@")
    if not at or not frame.isdigit():
        raise ProbeError(f"{text!r} is not a dump such as ram@300 or 08800000:4000@300")
    key = what.lower()
    if key in MEMORIES:
        addr, size = MEMORIES[key]
        return int(frame), key, addr, size
    addr_str, colon, size_str = what.partition(":")
    if not colon:
        raise ProbeError(f"{text!r} is not a dump such as ram@300 or 08800000:4000@300")
    addr = parse_number(addr_str, "an address")
    size = parse_number(size_str, "a length")
    if size <= 0:
        raise ProbeError(f"{text!r} asks for {size} bytes")
    return int(frame), f"{addr:08x}", addr, size


def _normalize_button(name: str) -> str:
    low = name.lower()
    mapped = BUTTON_ALIASES.get(low, low)
    if mapped not in BUTTONS:
        raise ProbeError(f"unknown PSP button {name!r}; expected one of {', '.join(BUTTONS)}")
    return mapped


def _pick_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def _find_emulator(explicit: Path | None) -> Path:
    if explicit is not None:
        if not explicit.is_file():
            raise PpssppError(f"PPSSPPHeadless not found at {explicit}")
        return explicit
    env = os.environ.get(EMULATOR_VARIABLE, "").strip()
    if env:
        path = Path(env)
        if not path.is_file():
            raise PpssppError(f"{EMULATOR_VARIABLE} points to {path}, which does not exist")
        return path
    raise PpssppError(f"set {EMULATOR_VARIABLE} or pass --emulator to name PPSSPPHeadless")


class _WebSocket:
    """Minimal RFC 6455 client for PPSSPP's local WebSocket debugger."""

    def __init__(self, host: str, port: int, path: str, timeout: float = 30.0) -> None:
        self._sock = socket.create_connection((host, port), timeout=timeout)
        self._sock.settimeout(timeout)
        self._buf = bytearray()
        key = base64.b64encode(os.urandom(16)).decode("ascii")
        handshake = (
            f"GET {path} HTTP/1.1\r\n"
            f"Host: {host}:{port}\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            f"Sec-WebSocket-Protocol: {WS_SUBPROTOCOL}\r\n"
            "Sec-WebSocket-Version: 13\r\n\r\n"
        ).encode("ascii")
        self._sock.sendall(handshake)
        header_bytes = self._read_until(b"\r\n\r\n")
        status_line = header_bytes.split(b"\r\n", 1)[0].decode("ascii", "replace")
        if " 101 " not in status_line:
            self.close()
            raise PpssppError(f"WebSocket handshake failed: {status_line}")
        expected = base64.b64encode(hashlib.sha1((key + WS_GUID).encode("ascii")).digest()).decode("ascii")
        headers = header_bytes.decode("ascii", "replace")
        if expected not in headers:
            self.close()
            raise PpssppError("WebSocket handshake returned an unexpected Sec-WebSocket-Accept")

    def _read_exact(self, n: int) -> bytes:
        while len(self._buf) < n:
            chunk = self._sock.recv(max(4096, n - len(self._buf)))
            if not chunk:
                raise PpssppError("PPSSPP closed the WebSocket connection")
            self._buf.extend(chunk)
        out = bytes(self._buf[:n])
        del self._buf[:n]
        return out

    def _read_until(self, marker: bytes) -> bytes:
        while True:
            idx = self._buf.find(marker)
            if idx != -1:
                end = idx + len(marker)
                out = bytes(self._buf[:end])
                del self._buf[:end]
                return out
            chunk = self._sock.recv(4096)
            if not chunk:
                raise PpssppError("PPSSPP closed the connection during WebSocket handshake")
            self._buf.extend(chunk)

    def send_text(self, text: str) -> None:
        self._send_frame(0x1, text.encode("utf-8"))

    def _send_frame(self, opcode: int, payload: bytes) -> None:
        mask = os.urandom(4)
        length = len(payload)
        header = bytearray([0x80 | opcode])
        if length < 126:
            header.append(0x80 | length)
        elif length < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack("!H", length))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack("!Q", length))
        header.extend(mask)
        masked = bytes(b ^ mask[i & 3] for i, b in enumerate(payload))
        self._sock.sendall(bytes(header) + masked)

    def recv_text(self, timeout: float | None = None) -> str:
        old = self._sock.gettimeout()
        if timeout is not None:
            self._sock.settimeout(timeout)
        try:
            chunks: list[bytes] = []
            while True:
                b0, b1 = self._read_exact(2)
                fin = (b0 & 0x80) != 0
                opcode = b0 & 0x0F
                masked = (b1 & 0x80) != 0
                length = b1 & 0x7F
                if length == 126:
                    length = struct.unpack("!H", self._read_exact(2))[0]
                elif length == 127:
                    length = struct.unpack("!Q", self._read_exact(8))[0]
                mask = self._read_exact(4) if masked else b""
                data = self._read_exact(length) if length else b""
                if masked:
                    data = bytes(b ^ mask[i & 3] for i, b in enumerate(data))
                if opcode == 0x9:  # ping
                    self._send_frame(0xA, data)
                    continue
                if opcode == 0xA:  # pong
                    continue
                if opcode == 0x8:  # close
                    raise PpssppError("PPSSPP closed the debugger WebSocket")
                if opcode in (0x0, 0x1, 0x2):
                    chunks.append(data)
                    if fin:
                        return b"".join(chunks).decode("utf-8", "replace")
        finally:
            if timeout is not None:
                self._sock.settimeout(old)

    def close(self) -> None:
        with contextlib.suppress(OSError):
            self._sock.close()


class PpssppSession:
    """High-level driver for a running ``PPSSPPHeadless --debugger=PORT`` process."""

    def __init__(self, ws: _WebSocket) -> None:
        self._ws = ws
        self._seq = 0
        self.stepping = False
        self.breakpoint_hits: list[dict] = []
        self.logs: list[dict] = []
        self._pending_stepping: list[dict] = []

    def _next_ticket(self) -> str:
        self._seq += 1
        return f"v{self._seq}"

    def _dispatch(self, msg: dict) -> None:
        event = msg.get("event")
        if event == "cpu.stepping":
            self.stepping = True
            self._pending_stepping.append(msg)
        elif event == "cpu.resume":
            self.stepping = False
        elif event == "cpu.breakpoint.hit":
            self.breakpoint_hits.append(msg)
        elif event == "log":
            self.logs.append(msg)

    def request(self, event: str, timeout: float = 60.0, **params: object) -> dict:
        ticket = self._next_ticket()
        payload = {"event": event, "ticket": ticket, **params}
        self._ws.send_text(json.dumps(payload))
        deadline = time.monotonic() + timeout
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise PpssppError(f"timed out waiting for reply to {event}")
            msg = json.loads(self._ws.recv_text(timeout=remaining))
            if msg.get("ticket") == ticket:
                if msg.get("event") == "error":
                    raise PpssppError(f"{event}: {msg.get('message', 'unknown error')}")
                return msg
            self._dispatch(msg)

    def send_nowait(self, event: str, **params: object) -> None:
        self._ws.send_text(json.dumps({"event": event, **params}))

    def wait_stepping(self, timeout: float = 60.0) -> dict:
        if self._pending_stepping:
            return self._pending_stepping.pop(0)
        deadline = time.monotonic() + timeout
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise PpssppError("timed out waiting for cpu.stepping")
            msg = json.loads(self._ws.recv_text(timeout=remaining))
            self._dispatch(msg)
            if self._pending_stepping:
                return self._pending_stepping.pop(0)

    def ensure_paused(self, timeout: float = 30.0) -> None:
        status = self.request("cpu.status", timeout=timeout)
        if status.get("stepping"):
            self.stepping = True
            self._pending_stepping.clear()
            return
        self._pending_stepping.clear()
        self.send_nowait("cpu.stepping")
        self.wait_stepping(timeout=timeout)

    def advance_frames(self, frames: int, timeout: float = 120.0) -> None:
        if frames <= 0:
            return
        self._pending_stepping.clear()
        self.request("cpu.runUntilTime", timeout=timeout, relativeUs=frames * FRAME_US)
        self.wait_stepping(timeout=timeout)

    def set_buttons(self, pressed: set[str]) -> None:
        buttons = {btn: (btn in pressed) for btn in BUTTONS}
        self.request("input.buttons.send", buttons=buttons)

    def screenshot(self, path: Path) -> None:
        reply = self.request("gpu.buffer.screenshot", type="uri")
        uri = reply.get("uri", "")
        prefix = "data:image/png;base64,"
        if not uri.startswith(prefix):
            raise PpssppError(f"unexpected screenshot response: {list(reply.keys())}")
        path.write_bytes(base64.b64decode(uri[len(prefix) :]))

    def read_memory(self, address: int, size: int) -> bytes:
        out = bytearray()
        offset = 0
        while offset < size:
            chunk = min(READ_CHUNK, size - offset)
            reply = self.request("memory.read", address=address + offset, size=chunk)
            out.extend(base64.b64decode(reply["base64"]))
            offset += chunk
        return bytes(out)

    def write_memory(self, address: int, data: bytes) -> None:
        offset = 0
        while offset < len(data):
            chunk = data[offset : offset + READ_CHUNK]
            self.request("memory.write", address=address + offset, base64=base64.b64encode(chunk).decode("ascii"))
            offset += len(chunk)

    def registers(self) -> list[tuple[str, int]]:
        reply = self.request("cpu.getAllRegs")
        regs: list[tuple[str, int]] = []
        for category in reply.get("categories", []):
            if category.get("name") == "GPR":
                names = category.get("registerNames", [])
                vals = category.get("uintValues", [])
                regs.extend(zip(names, vals, strict=False))
                break
        return regs

    def save_state(self, path: Path) -> None:
        # Queued and completed on the next emulated frame.
        self.request("game.state.save", path=str(path.resolve()))
        self.advance_frames(1)

    def load_state(self, path: Path) -> None:
        self.request("game.state.load", path=str(path.resolve()))
        self.advance_frames(1)

    def close(self) -> None:
        self._ws.close()


def _connect(port: int, proc: subprocess.Popen[bytes], deadline: float) -> PpssppSession:
    last_err: Exception | None = None
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            stderr = proc.stderr.read().decode("utf-8", "replace") if proc.stderr else ""
            raise PpssppError(f"PPSSPPHeadless exited early ({proc.returncode}): {stderr.strip()}")
        try:
            ws = _WebSocket("127.0.0.1", port, "/debugger", timeout=10.0)
            session = PpssppSession(ws)
            ver = session.request("version", name="ventris-workbench", version=__version__)
            if ver.get("pid") not in (None, proc.pid):
                ws.close()
                raise PpssppError(f"port {port} answered with pid {ver.get('pid')}, expected {proc.pid}")
            return session
        except (OSError, PpssppError) as err:
            last_err = err
            time.sleep(0.1)
    raise PpssppError(f"could not connect to PPSSPPHeadless on port {port}: {last_err}")


def _write_hits(path: Path, hits: list[dict], kind: str) -> None:
    counts: dict[tuple[int, str], list[int]] = defaultdict(list)
    for item in hits:
        hit = item.get("hit", {})
        if hit.get("kind") != "memory":
            continue
        if hit.get("access") != kind:
            continue
        counts[(hit.get("pc", 0), hit.get("source", ""))].append(hit.get("address", 0))
    lines = [f"# {kind} watch hits ({sum(len(v) for v in counts.values())} total)"]
    for (pc, source), addrs in sorted(counts.items(), key=lambda kv: (-len(kv[1]), kv[0])):
        lo, hi = min(addrs), max(addrs)
        tag = f" ({source})" if source else ""
        lines.append(f"pc={pc:08x}{tag}  hits={len(addrs)}  range={lo:08x}-{hi:08x}")
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def _resolve_save_path(save_name: str, output: Path) -> Path:
    save_path = Path(save_name)
    if not save_path.is_absolute() and save_path.parent == Path("."):
        return output.parent / save_path
    return save_path


def _write_exec_log(path: Path, logs: list[dict]) -> None:
    lines = [f"# execution trace ({len(logs)} log messages)"]
    for msg in logs:
        text = str(msg.get("message", "")).rstrip("\r\n")
        lines.append(text)
    path.write_text("\n".join(lines) + "\n", encoding="utf-8")


def run(
    game: Path,
    output: Path,
    plan: Plan,
    *,
    emulator: Path | None = None,
    portable: Path | None = None,
    timeout: int = 300,
) -> list[Path]:
    """Run ``game`` in PPSSPPHeadless according to ``plan`` and return the written files."""
    if plan.frames < 0:
        raise ProbeError(f"frames must be non-negative, got {plan.frames}")
    if not game.is_file():
        raise PpssppError(f"game image not found: {game}")
    binary = _find_emulator(emulator)

    # Validate plan before launching the emulator.
    # Normalize button aliases (l/r/l1/r1 -> ltrigger/rtrigger) before handing to button_changes.
    normalized_input: list[str] = []
    for step in plan.input:
        parts = step.split(":")
        if len(parts) == 3 and parts[2]:
            parts[2] = ",".join(_normalize_button(b) for b in parts[2].split(",") if b)
        normalized_input.append(":".join(parts))
    deltas = button_changes(normalized_input, plan.frames, names=BUTTONS)
    held: set[str] = set()
    changes: dict[int, set[str]] = {}
    for frame in sorted(deltas):
        for btn, pressed in deltas[frame]:
            if pressed:
                held.add(btn)
            else:
                held.discard(btn)
        changes[frame] = set(held)
    dumps_by_frame: dict[int, list[tuple[str, int, int]]] = defaultdict(list)
    for item in plan.dumps:
        frame, name, addr, size = parse_dump(item)
        dumps_by_frame[frame].append((name, addr, size))
    read_ranges = [parse_range(r) for r in plan.reads]
    write_ranges = [parse_range(r) for r in plan.writes]
    exec_addrs = [parse_number(a, "an address") for a in plan.exec]
    save_target: tuple[Path, int] | None = None
    if plan.save:
        save_name, save_frame = parse_save(plan.save)
        save_path = _resolve_save_path(save_name, output)
        save_target = (save_path, save_frame)
    pokes: list[Poke] = [parse_poke(p) for p in plan.pokes]
    pokes_by_frame: dict[int, list[Poke]] = defaultdict(list)
    for poke in pokes:
        pokes_by_frame[0 if poke.frame is None else poke.frame].append(poke)

    shots_set = set(plan.shots)
    regs_set = set(plan.registers)
    has_watches = bool(read_ranges or write_ranges or exec_addrs)
    cpu_core = plan.cpu or ("jit-ir" if (read_ranges or write_ranges) else "jit")

    output.parent.mkdir(parents=True, exist_ok=True)
    port = _pick_port()
    temp_dir: tempfile.TemporaryDirectory[str] | None = None
    if portable is not None:
        portable.mkdir(parents=True, exist_ok=True)
        memstick = portable
    else:
        temp_dir = tempfile.TemporaryDirectory(prefix="ventris-psp-")
        memstick = Path(temp_dir.name)

    cmd = [
        str(binary),
        f"--debugger={port}",
        f"--memstick={memstick}",
        f"--graphics={plan.graphics}",
        f"--cpu={cpu_core}",
    ]
    if plan.state is not None:
        if not plan.state.is_file():
            raise PpssppError(f"saved state not found: {plan.state}")
        cmd.append(f"--state={plan.state.resolve()}")
    cmd.append(str(game.resolve()))

    proc = subprocess.Popen(
        cmd,
        cwd=binary.parent,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    written: list[Path] = []
    session: PpssppSession | None = None
    try:
        deadline = time.monotonic() + timeout
        session = _connect(port, proc, min(deadline, time.monotonic() + 30.0))
        # Wait until PPSSPP finishes booting and hits the initial debugger pause.
        session.ensure_paused(timeout=30.0)
        if not plan.real_time:
            session.request("game.speed.set", fastForward=True)

        # Collect every frame where an action needs to happen.
        stops: set[int] = {plan.frames}
        stops.update(changes.keys())
        stops.update(shots_set)
        stops.update(dumps_by_frame.keys())
        stops.update(regs_set)
        stops.update(pokes_by_frame.keys())
        if save_target is not None:
            stops.add(save_target[1])
        if has_watches and plan.trace_from <= plan.frames:
            stops.add(plan.trace_from)
        stops = {f for f in stops if 0 <= f <= plan.frames}

        watches_installed = False
        current = 0
        for target in sorted(stops):
            if target > current:
                session.advance_frames(target - current, timeout=max(5.0, deadline - time.monotonic()))
                current = target
            if target in pokes_by_frame:
                for poke in pokes_by_frame[target]:
                    session.write_memory(poke.address, poke.data())
            if target in changes:
                session.set_buttons(changes[target])
            if has_watches and not watches_installed and target >= plan.trace_from:
                for start, end in read_ranges:
                    session.request(
                        "memory.breakpoint.add",
                        address=start,
                        size=end - start,
                        enabled=False,
                        log=True,
                        read=True,
                        write=False,
                    )
                for start, end in write_ranges:
                    session.request(
                        "memory.breakpoint.add",
                        address=start,
                        size=end - start,
                        enabled=False,
                        log=True,
                        read=False,
                        write=True,
                    )
                for addr in exec_addrs:
                    session.request(
                        "cpu.breakpoint.add",
                        address=addr,
                        enabled=False,
                        log=True,
                        logFormat="pc={pc} a0={a0} a1={a1} a2={a2} a3={a3} v0={v0} v1={v1} sp={sp} ra={ra}",
                    )
                watches_installed = True
            if target in shots_set:
                shot_path = Path(f"{output}-shot-{target}.png")
                session.screenshot(shot_path)
                written.append(shot_path)
            if target in dumps_by_frame:
                for name, addr, size in dumps_by_frame[target]:
                    dump_path = Path(f"{output}-{name}-{target}.bin")
                    dump_path.write_bytes(session.read_memory(addr, size))
                    written.append(dump_path)
            if target in regs_set:
                reg_path = Path(f"{output}-regs-{target}.txt")
                lines = [f"{name:4s} = {val:08x}" for name, val in session.registers()]
                reg_path.write_text("\n".join(lines) + "\n", encoding="utf-8")
                written.append(reg_path)
            if save_target is not None and target == save_target[1]:
                save_target[0].parent.mkdir(parents=True, exist_ok=True)
                session.save_state(save_target[0])
                written.append(save_target[0])

        if read_ranges:
            reads_path = Path(f"{output}-reads.txt")
            _write_hits(reads_path, session.breakpoint_hits, "read")
            written.append(reads_path)
        if write_ranges:
            writes_path = Path(f"{output}-writes.txt")
            _write_hits(writes_path, session.breakpoint_hits, "write")
            written.append(writes_path)
        if exec_addrs:
            exec_path = Path(f"{output}-exec.txt")
            _write_exec_log(exec_path, session.logs)
            written.append(exec_path)
    finally:
        if session is not None:
            session.close()
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait(timeout=5)
        if temp_dir is not None:
            temp_dir.cleanup()

    return written
