#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Exercise the isolated VST3 worker under Xvfb with gated owner-thread calls."""

import argparse
import ctypes
import fcntl
import mmap
import os
import select
import shutil
import socket
import struct
import subprocess
import tempfile
import time
from contextlib import contextmanager
from pathlib import Path


RATE = 48_000
DEADLINE = 512 / RATE
BLOCK = 128
PROTOCOL_VERSION = 6
STATE_PART_BYTES = 256 * 1024
MAX_STATE_BYTES = 16 * 1024 * 1024
CONTROL = 128
STATE = 1
PARAMS = 2
REPORT = 4
COMMAND = 8
NOTICES = 8
SUBSTITUTED = 16
TIMING = 32
TRANSPORT = struct.pack("<BBBB8dQi", 1, 4, 4, 0, 120.0, *([0.0] * 7), 0, 0)
MIDI_PACKET_BYTES = 2 + 4096 * 4


def encode_midi_events(events):
    """Encode (offset, note, velocity, channel, kind) records into the live packet."""
    assert len(events) <= 4096, "the live protocol carries at most 4096 events"
    packet = bytearray(MIDI_PACKET_BYTES)
    struct.pack_into("<H", packet, 0, len(events))
    for index, (offset, note, velocity, channel, kind) in enumerate(events):
        at = 2 + index * 4
        packet[at:at + 4] = bytes(
            (offset, note, velocity, ((channel & 0xF) << 4) | (kind & 0xF))
        )
    return bytes(packet)


def read_exact(fd, size):
    data = bytearray()
    timeout = time.monotonic() + 2
    while len(data) < size:
        ready, _, _ = select.select([fd], [], [], max(0, timeout - time.monotonic()))
        if not ready:
            raise TimeoutError(f"worker returned {len(data)} of {size} bytes")
        chunk = os.read(fd, size - len(data))
        if not chunk:
            raise EOFError(f"worker returned {len(data)} of {size} bytes before exit")
        data.extend(chunk)
    return bytes(data)


def sized(fd):
    length, = struct.unpack("<I", read_exact(fd, 4))
    assert length <= 1024 * 1024, length
    return read_exact(fd, length)


def editor_command(kind):
    title = b"Rusty gated VST3 editor" if kind == 1 else b""
    return struct.pack("<BH", kind, len(title)) + title


SHARED = False

class SharedRing:
    # Fixed wire geometry, independently checked against the worker.
    # The sidechain region follows the parameter packet and is always present.
    midi_at = 1128
    midi_bytes = 2 + 4096 * 4
    params_at = midi_at + midi_bytes
    params_bytes = 1 + 64 * 13
    sidechain_at = (24 + 80 + 1024 + midi_bytes + params_bytes + 3) & ~3
    output_at = (sidechain_at + 1024 + 3) & ~3
    slot_bytes = (output_at + 1024 + 7) & ~7

    def __init__(self):
        self.fd = os.memfd_create("rusty-vst3-test", os.MFD_CLOEXEC | os.MFD_ALLOW_SEALING)
        os.ftruncate(self.fd, 64 + 3 * self.slot_bytes)
        fcntl.fcntl(self.fd, fcntl.F_ADD_SEALS, fcntl.F_SEAL_GROW | fcntl.F_SEAL_SHRINK)
        self.ready = os.eventfd(0, os.EFD_CLOEXEC)
        self.done = os.eventfd(0, os.EFD_CLOEXEC | os.EFD_NONBLOCK)
        self.map = mmap.mmap(self.fd, 0)
        struct.pack_into("<7I", self.map, 0, 0x31485352, PROTOCOL_VERSION, RATE, 2, BLOCK, 3, self.slot_bytes)
        self.sequence = 0
        self.sources = [fcntl.fcntl(fd, fcntl.F_DUPFD_CLOEXEC, 6) for fd in (self.fd, self.ready, self.done)]

    def inherit(self):
        for source, dest in zip(self.sources, (3, 4, 5)):
            os.dup2(source, dest)

    def prepare(self, level, opcode, midi, gain, transport):
        self.sequence += 1
        at = 64 + (self.sequence - 1) % 3 * self.slot_bytes
        struct.pack_into("<I", self.map, at + 16, (opcode & STATE) | (2 if opcode & 4 else 0))
        self.map[at+24:at+104] = transport
        self.map[at+104:at+1128] = struct.pack(f"<{BLOCK*2}f", *([level]*(BLOCK*2)))
        midi = midi or b""
        assert len(midi) <= self.midi_bytes, len(midi)
        self.map[at+self.midi_at:at+self.midi_at+self.midi_bytes] = midi.ljust(self.midi_bytes, b"\0")
        params = struct.pack("<BBId", 1, 0, 0, gain) if gain is not None else b""
        self.map[at+self.params_at:at+self.params_at+self.params_bytes] = params.ljust(self.params_bytes, b"\0")
        struct.pack_into("<Q", self.map, at, self.sequence)
        return at

    def exchange(self, level, opcode, midi, gain, transport):
        at = self.prepare(level, opcode, midi, gain, transport)
        os.eventfd_write(self.ready, 1)
        assert select.select([self.done], [], [], 2)[0], "shared worker deadline"
        os.eventfd_read(self.done)
        assert struct.unpack_from("<Q", self.map, at+8)[0] == self.sequence
        flags = struct.unpack_from("<I", self.map, at+20)[0]
        assert not flags & 2, "valid slot skipped"
        pcm = struct.unpack_from(f"<{BLOCK*2}f", self.map, at+self.output_at)
        return pcm, flags

    def close(self):
        self.map.close()
        for fd in (self.fd, self.ready, self.done, *self.sources):
            os.close(fd)


class Worker:
    def __init__(self, process, instrument, ring=None):
        self.ring = ring
        self.process = process
        self.instrument = instrument
        self.output = process.stdout.fileno()
        ready = read_exact(self.output, 16 + 32)
        assert ready[:4] == b"WPRT", ready[:4]
        version, self.latency, self.tail = struct.unpack_from("<III", ready, 4)
        assert version == PROTOCOL_VERSION, f"worker sent version {version}, expected {PROTOCOL_VERSION}"
        sized(self.output)  # Parameter list.
        self.state_data = bytearray()
        self.state_left = None
        self.blocks = self.late = self.substitutions = 0
        self.worst = 0.0
        self.notice_records = []
        self.stderr = None

    def state_part(self):
        left, = struct.unpack("<I", read_exact(self.output, 4))
        if self.state_left is None:
            assert left <= MAX_STATE_BYTES, left
        else:
            assert left == self.state_left, (left, self.state_left)
        count = min(left, STATE_PART_BYTES)
        self.state_data.extend(read_exact(self.output, count))
        if left > count:
            self.state_left = left - count
            return None
        state = bytes(self.state_data)
        self.state_data.clear()
        self.state_left = None
        return state

    def midi_packet(self, note_on, midi_events):
        if not self.instrument:
            return None
        if midi_events is not None:
            return encode_midi_events(midi_events)
        if note_on:
            return encode_midi_events([(0, 60, 100, 0, 1)])
        return None

    def exchange(self, level=None, *, opcode=0, command=None, note_on=False, midi_events=None, gain=None, transport=TRANSPORT):
        command_notices = []
        if self.ring is not None and level is not None and command is not None:
            command_notices = self.exchange(command=command)[3]
            command = None
        control = level is None
        if control:
            opcode |= CONTROL
        if command is not None:
            opcode |= COMMAND
        if gain is not None:
            opcode |= PARAMS
        midi = self.midi_packet(note_on, midi_events)
        packet = bytearray([opcode])
        if not control:
            packet.extend(transport)
            packet.extend(struct.pack(f"<{BLOCK * 2}f", *([level] * (BLOCK * 2))))
            if self.instrument:
                packet.extend((midi or b"").ljust(MIDI_PACKET_BYTES, b"\0"))
            if gain is not None:
                packet.extend(struct.pack("<BBId", 1, 0, 0, gain))
        if command is not None:
            packet.extend(editor_command(command))
        start = time.monotonic()
        if self.ring is not None and not control:
            assert command is None, "shared editor commands use the control pipe"
            pcm, flags = self.ring.exchange(level, opcode, midi, gain, transport)
            status = (TIMING if flags & 16 else 0) | (REPORT if flags & 1 else 0) | (NOTICES if flags & 8 else 0)
            if status & TIMING:
                self.latency, self.tail = struct.unpack("<II", read_exact(self.output, 8))
            report = sized(self.output) if status & REPORT else None
            state = None
            if flags & 4:
                assert read_exact(self.output, 1) == b"\1"
                state = self.state_part()
        else:
            self.process.stdin.write(packet)
            self.process.stdin.flush()
            status = read_exact(self.output, 1)[0]
            assert bool(status & CONTROL) == control, status
            pcm = struct.unpack(f"<{BLOCK*2}f", read_exact(self.output, BLOCK*8)) if not control else ()
            if status & TIMING:
                self.latency, self.tail = struct.unpack("<II", read_exact(self.output, 8))
            state = self.state_part() if status & STATE else None
            report = sized(self.output) if status & REPORT else None
        if not control:
            took = time.monotonic() - start
            self.blocks += 1
            self.late += took >= DEADLINE
            self.substitutions += bool(status & SUBSTITUTED)
            self.worst = max(self.worst, took)
        notices = []
        if status & NOTICES:
            count = read_exact(self.output, 1)[0]
            records = list(struct.iter_unpack("<BI", read_exact(self.output, 5 * count)))
            self.notice_records.extend(records)
            notices = [kind for kind, _ in records]
        assert not status & 2, f"worker rejected state capture: {status:#x}"
        assert 3 not in notices, "worker refused the editor"
        return pcm, state, report, command_notices + notices

    def snapshot(self):
        deadline = time.monotonic() + 2
        reply = self.exchange(opcode=STATE)
        while reply[1] is None:
            assert time.monotonic() < deadline, "state snapshot did not arrive"
            reply = self.exchange()
        return reply[1]

    def send_block_no_wait(self, level, *, midi_events=None, gain=None, transport=TRANSPORT):
        """Send one block without waiting, so a fatal worker error is visible."""
        midi = self.midi_packet(False, midi_events)
        opcode = PARAMS if gain is not None else 0
        if self.ring is not None:
            assert self.instrument, "event capacity test uses an instrument"
            self.ring.prepare(level, opcode, midi, gain, transport)
            os.eventfd_write(self.ring.ready, 1)
            return
        packet = bytearray([opcode])
        packet.extend(transport)
        packet.extend(struct.pack(f"<{BLOCK * 2}f", *([level] * (BLOCK * 2))))
        if self.instrument:
            packet.extend((midi or b"").ljust(MIDI_PACKET_BYTES, b"\0"))
        if gain is not None:
            packet.extend(struct.pack("<BBId", 1, 0, 0, gain))
        self.process.stdin.write(packet)
        self.process.stdin.flush()

    def wet(self, level, expected_gain=1.0, **kwargs):
        pcm, state, report, notices = self.exchange(level, **kwargs)
        expected = 0.125 * expected_gain if self.instrument else 0.5 * expected_gain * level
        assert set(pcm) == {expected}, (set(pcm), expected)
        return state, report, notices


@contextmanager
def start_worker(executable, bundle, gate, instrument, state=None, dynamic_latency=False, transport_echo=False, edit_feedback=False, capture_stderr=False, observe=False, full_stderr=False, expected_exit=0, large_state=False, window_edit=False):
    assert not (capture_stderr and full_stderr)
    ring = SharedRing() if SHARED else None
    mode = ("stream-vst3-shm-instrument" if instrument else "stream-vst3-shm-effect") if SHARED else ("stream-vst3-instrument" if instrument else "stream-vst3-effect")
    args = [executable, mode, bundle, str(RATE)]
    if state is not None:
        args.append(state)
    env = {**os.environ, "RUSTY_LIVE_WORKER": "1", "RUSTY_VST3_TEST_GATE": str(gate)}
    if large_state:
        env["RUSTY_VST3_TEST_LARGE_STATE"] = "1"
    if dynamic_latency:
        env["RUSTY_VST3_TEST_LATENCY"] = "1"
    if transport_echo:
        env["RUSTY_VST3_TEST_TRANSPORT"] = "1"
    if edit_feedback:
        env["RUSTY_VST3_TEST_FEEDBACK"] = "1"
    if window_edit:
        env["RUSTY_VST3_TEST_WINDOW_EDIT"] = "1"
    if observe:
        env["RUSTY_VST3_TEST_OBSERVE"] = "1"
        env["RUSTY_DEBUG_WORKER"] = "1"
    if instrument:
        env["RUSTY_VST3_TEST_INSTRUMENT"] = "1"
    else:
        env.pop("RUSTY_VST3_TEST_INSTRUMENT", None)
    stderr_read_fd = None
    stderr_write_fd = None
    filled_stderr_bytes = 0
    if full_stderr:
        # Fill a private pipe to capacity before the worker inherits its write end. The read
        # end stays open and intentionally undrained, forcing any synchronous stderr writer to
        # block exactly like a stalled log consumer while the worker must still reply and exit.
        stderr_read_fd, stderr_write_fd = os.pipe()
        flags = fcntl.fcntl(stderr_write_fd, fcntl.F_GETFL)
        fcntl.fcntl(stderr_write_fd, fcntl.F_SETFL, flags | os.O_NONBLOCK)
        try:
            while True:
                try:
                    filled_stderr_bytes += os.write(stderr_write_fd, b"x" * 4096)
                except BlockingIOError:
                    break
        finally:
            fcntl.fcntl(stderr_write_fd, fcntl.F_SETFL, flags)
        if hasattr(fcntl, "F_GETPIPE_SZ"):
            capacity = fcntl.fcntl(stderr_write_fd, fcntl.F_GETPIPE_SZ)
            assert filled_stderr_bytes == capacity, (filled_stderr_bytes, capacity)
        stderr = stderr_write_fd
    else:
        stderr = subprocess.PIPE if capture_stderr else None
    try:
        with subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=stderr, env=env, preexec_fn=ring.inherit if ring else None, close_fds=not bool(ring)) as process:
            if stderr_write_fd is not None:
                os.close(stderr_write_fd)
                stderr_write_fd = None
            try:
                worker = Worker(process, instrument, ring)
                worker.stderr = process.stderr
                worker.full_stderr_bytes = filled_stderr_bytes
                yield worker
                if process.poll() is None:
                    process.stdin.close()
                if expected_exit is not None:
                    rc = process.wait(timeout=4)
                    assert rc == expected_exit, (
                        f"worker exited with {rc}, expected {expected_exit}"
                    )
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait(timeout=4)
                if ring:
                    ring.close()
    finally:
        if stderr_write_fd is not None:
            os.close(stderr_write_fd)
        if stderr_read_fd is not None:
            os.close(stderr_read_fd)


@contextmanager
def start_worker_socket_stderr(executable, bundle, gate, instrument, full, nonblocking, expected_exit=0):
    ring = SharedRing() if SHARED else None
    mode = ("stream-vst3-shm-instrument" if instrument else "stream-vst3-shm-effect") if SHARED else ("stream-vst3-instrument" if instrument else "stream-vst3-effect")
    args = [executable, mode, bundle, str(RATE)]
    env = {**os.environ, "RUSTY_LIVE_WORKER": "1", "RUSTY_VST3_TEST_GATE": str(gate)}
    if instrument:
        env["RUSTY_VST3_TEST_INSTRUMENT"] = "1"
    else:
        env.pop("RUSTY_VST3_TEST_INSTRUMENT", None)
    env.pop("RUSTY_DEBUG_WORKER", None)
    read_sock, write_sock = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        write_sock.setblocking(False)
        if full:
            while True:
                try:
                    write_sock.send(b"x" * 4096)
                except BlockingIOError:
                    break
        write_sock.setblocking(not nonblocking)
        flags_before = fcntl.fcntl(write_sock.fileno(), fcntl.F_GETFL)
        with subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=write_sock.fileno(), env=env, preexec_fn=ring.inherit if ring else None, close_fds=not bool(ring)) as process:
            try:
                worker = Worker(process, instrument, ring)
                worker.socket_read = read_sock
                worker.socket_write = write_sock
                worker.socket_flags_before = flags_before
                yield worker
                if process.poll() is None:
                    process.stdin.close()
                if expected_exit is not None:
                    rc = process.wait(timeout=4)
                    assert rc == expected_exit, (
                        f"worker exited with {rc}, expected {expected_exit}"
                    )
            finally:
                if process.poll() is None:
                    process.kill()
                    process.wait(timeout=4)
                if ring:
                    ring.close()
    finally:
        read_sock.close()
        write_sock.close()


def capacity_held_events():
    # 249 distinct (channel, pitch) slots, repeated in each of 16 blocks:
    # 249 * 16 = 3984 held note-ons in the worker's panic/release accounting.
    slots = [(channel, pitch) for channel in range(16) for pitch in range(60, 76)]
    assert len(slots) == 256
    return [(0, pitch, 100, channel, 1) for channel, pitch in slots[:249]]


def capacity_block(pressure_count, pressures_before=False):
    panic = (0, 0, 0, 0, 2)
    pressures = [
        (1 + (index % 120), 60, 100, index % 16, 8)
        for index in range(pressure_count)
    ]
    note = (64, 60, 100, 0, 1)
    if pressures_before:
        return pressures + [panic, note]
    return [panic] + pressures + [note]


def establish_3984_held(worker):
    held = capacity_held_events()
    for _ in range(16):
        pcm, _, _, _ = worker.exchange(0.0, midi_events=held)
        assert set(pcm) == {0.125}, set(pcm)


VST3HOST_STATE_MAGIC = b"VST3HOST_STATE\0\0"


def decode_observation(state):
    assert state[:16] == VST3HOST_STATE_MAGIC, state[:16]
    version, component_len, _controller_len = struct.unpack_from("<III", state, 16)
    assert version == 1, version
    component = state[28:28 + component_len]
    assert len(component) >= 20 and component[8:12] == b"OBS1", component[8:20]
    gain = struct.unpack_from("<d", component, 0)[0]
    event_count, param_count = struct.unpack_from("<II", component, 12)
    pos = 20
    events = [
        struct.unpack_from("<IiBBBH3x", component, pos + index * 16)
        for index in range(event_count)
    ]
    pos += event_count * 16
    params = [
        struct.unpack_from("<IIif", component, pos + index * 16)
        for index in range(param_count)
    ]
    assert pos + param_count * 16 == len(component), (len(component), pos, param_count)
    return gain, events, params


def expected_held_observation(start_block=0):
    expected = []
    for block in range(start_block, start_block + 16):
        for offset, note, velocity, channel, kind in capacity_held_events():
            assert (offset, kind) == (0, 1)
            expected.append((block, offset, 0, channel, note, velocity))
    return expected


def expected_panic_release_observation(block, offset=0):
    counts = {}
    for _, note, _, channel, _ in capacity_held_events():
        counts[(channel, note)] = counts.get((channel, note), 0) + 16
    expected = []
    for channel in range(16):
        for note in range(128):
            for _ in range(counts.get((channel, note), 0)):
                expected.append((block, offset, 1, channel, note, 0))
    return expected


def expected_pressure_observation(block, pressure_count):
    return [
        (block, 1 + (index % 120), 2, index % 16, 60, 100)
        for index in range(pressure_count)
    ]


def controller_capacity_block():
    panic = (0, 0, 0, 0, 2)
    mapped_cc1 = [(10, 1, 100, index % 16, 6) for index in range(112)]
    unmapped_cc2 = [(20, 2, 64, 0, 6) for _ in range(8)]
    tail = (64, 60, 100, 0, 1)
    return [panic] + mapped_cc1 + unmapped_cc2 + [tail]


def check_midi_capacity(executable, bundle, directory):
    directory.mkdir()
    tail_after_panic = (16, 64, 0, 0, 60, 100)

    # Real plugin observations: 3984 releases + 111 poly-pressure + tail note.
    with start_worker(executable, bundle, directory / "fits", True, observe=True) as worker:
        establish_3984_held(worker)
        pcm, _, _, _ = worker.exchange(0.0, midi_events=capacity_block(111))
        assert set(pcm) == {0.125}, set(pcm)
        gain, events, params = decode_observation(worker.snapshot())
        assert abs(gain - 1.0) < 1e-9, gain
        expected = (
            expected_held_observation(0)
            + expected_panic_release_observation(16)
            + expected_pressure_observation(16, 111)
            + [tail_after_panic]
        )
        assert events == expected, (len(events), len(expected))
        assert params == [], params
        assert worker.substitutions == 0
    # Pressure before the panic keeps the same releases and trailing note.
    with start_worker(executable, bundle, directory / "ordered", True, observe=True) as worker:
        establish_3984_held(worker)
        pcm, _, _, _ = worker.exchange(0.0, midi_events=capacity_block(111, pressures_before=True))
        assert set(pcm) == {0.125}, set(pcm)
        gain, events, params = decode_observation(worker.snapshot())
        assert abs(gain - 1.0) < 1e-9, gain
        expected = (
            expected_held_observation(0)
            + expected_pressure_observation(16, 111)
            + expected_panic_release_observation(16)
            + [tail_after_panic]
        )
        assert events == expected, (len(events), len(expected))
        assert params == [], params
    # Mapped CC1 and sustain CC64 update the parameter queue; unmapped CC2
    # adds nothing, and only panic releases + tail note use IEventList slots.
    with start_worker(executable, bundle, directory / "controllers", True, observe=True) as worker:
        pcm, _, _, _ = worker.exchange(0.0, midi_events=[(5, 0, 127, 0, 3)])
        assert set(pcm) == {0.0}, set(pcm)
        establish_3984_held(worker)
        pcm, _, _, _ = worker.exchange(0.0, midi_events=controller_capacity_block())
        assert set(pcm) == {0.125}, set(pcm)
        gain, events, params = decode_observation(worker.snapshot())
        assert abs(gain - 1.0) < 1e-9, gain
        expected = (
            expected_held_observation(1)
            + expected_panic_release_observation(17)
            + [(17, 64, 0, 0, 60, 100)]
        )
        assert events == expected, (len(events), len(expected))
        expected_params = (
            [(0, 2, 5, 1.0)]
            + [(17, 2, 0, 0.0)]
            + [(17, 1, 10, 100 / 127)] * 112
        )
        assert len(params) == len(expected_params), (len(params), len(expected_params))
        for actual, wanted in zip(params, expected_params):
            assert actual[:3] == wanted[:3], (actual, wanted)
            assert abs(actual[3] - wanted[3]) < 1e-6, (actual, wanted)
    # Zero-velocity note-on releases a held note and leaves no outstanding
    # voice: the following panic emits nothing before the trailing note.
    with start_worker(executable, bundle, directory / "zero-release", True, observe=True) as worker:
        pcm, _, _, _ = worker.exchange(0.0, midi_events=[(0, 60, 100, 0, 1)])
        assert set(pcm) == {0.125}, set(pcm)
        pcm, _, _, _ = worker.exchange(0.0, midi_events=[(0, 60, 0, 0, 1)])
        assert set(pcm) == {0.0}, set(pcm)
        pcm, _, _, _ = worker.exchange(
            0.0, midi_events=[(0, 0, 0, 0, 2), (20, 64, 77, 0, 1)]
        )
        assert set(pcm) == {0.125}, set(pcm)
        gain, events, params = decode_observation(worker.snapshot())
        assert abs(gain - 1.0) < 1e-9, gain
        assert params == [], params
        assert events == [
            (0, 0, 0, 0, 60, 100),
            (1, 0, 1, 0, 60, 0),
            (2, 20, 0, 0, 64, 77),
        ], events
    # 17 blocks of 255 zero-velocity note-ons are note-offs, not 4,335 held
    # voices; panic remains accepted and observes no spurious releases.
    with start_worker(executable, bundle, directory / "zero-burst", True, observe=True) as worker:
        zero_block = [(0, 60, 0, 0, 1)] * 255
        for _ in range(17):
            pcm, _, _, _ = worker.exchange(0.0, midi_events=zero_block)
            assert set(pcm) == {0.0}, set(pcm)
        pcm, _, _, _ = worker.exchange(0.0, midi_events=[(0, 0, 0, 0, 2)])
        assert set(pcm) == {0.0}, set(pcm)
        gain, events, params = decode_observation(worker.snapshot())
        assert abs(gain - 1.0) < 1e-9, gain
        expected = []
        for block in range(17):
            expected.extend((block, 0, 1, 0, 60, 0) for _ in range(255))
        assert events == expected, (len(events), len(expected))
        assert params == [], params
    # 3984 releases + 112 pressure + note = 4097: must fail explicitly, not succeed.
    with start_worker(
        executable,
        bundle,
        directory / "overflow",
        True,
        capture_stderr=True,
        observe=True,
        expected_exit=None,
    ) as worker:
        establish_3984_held(worker)
        worker.send_block_no_wait(0.0, midi_events=capacity_block(112))
        try:
            rc = worker.process.wait(timeout=2)
        except subprocess.TimeoutExpired:
            worker.process.kill()
            worker.process.wait()
            raise AssertionError(
                "VST3 worker reported success after overflowing the 4096-event queue"
            )
        assert rc != 0, "VST3 worker exited successfully after overflowing the 4096-event queue"
        text = worker.stderr.read().decode(errors="replace") if worker.stderr else ""
        assert "VST3 MIDI capacity exceeded" in text, text
    print(
        f"{bundle.stem} instrument: plugin-observed 3984 held note releases, pressure "
        "and note ordering, mapped/unmapped controllers + sustain release, "
        "zero-velocity note normalization, and explicit 4097 capacity rejection passed",
        flush=True,
    )


def check_member_expression(executable, bundle, directory):
    directory.mkdir()
    with start_worker(
        executable, bundle, directory / "member-expression", True, observe=True
    ) as worker:
        events = [
            (0, 60, 100, 1, 1),
            (0, 60, 100, 2, 1),
            (10, 0, 96, 1, 4),
            (10, 0, 32, 2, 4),
            (20, 60, 90, 1, 8),
            (20, 60, 40, 2, 8),
            (30, 74, 100, 1, 6),
            (30, 74, 50, 2, 6),
            (40, 0, 65, 1, 7),
            (40, 0, 20, 2, 7),
        ]
        pcm, _, _, _ = worker.exchange(0.0, midi_events=events)
        assert set(pcm) == {0.125}, set(pcm)
        pcm, _, _, _ = worker.exchange(
            0.0,
            midi_events=[(0, 60, 0, 1, 0), (0, 60, 0, 2, 0)],
        )
        assert set(pcm) == {0.0}, set(pcm)
        gain, seen_events, params = decode_observation(worker.snapshot())
        assert abs(gain - 1.0) < 1e-9, gain
        assert seen_events == [
            (0, 0, 0, 1, 60, 100),
            (0, 0, 0, 2, 60, 100),
            (0, 20, 2, 1, 60, 90),
            (0, 20, 2, 2, 60, 40),
            (1, 0, 1, 1, 60, 0),
            (1, 0, 1, 2, 60, 0),
        ], seen_events
        expected_params = [
            (0, 101, 10, 12288 / 16383),
            (0, 102, 10, 4096 / 16383),
            (0, 301, 30, 100 / 127),
            (0, 302, 30, 50 / 127),
            (0, 201, 40, 65 / 127),
            (0, 202, 40, 20 / 127),
        ]
        assert len(params) == len(expected_params), params
        for actual, wanted in zip(params, expected_params):
            assert actual[:3] == wanted[:3], (actual, wanted)
            assert abs(actual[3] - wanted[3]) < 1e-6, (actual, wanted)
        assert worker.substitutions == 0
    print(
        f"{bundle.stem} instrument: member-channel pitch, pressure and CC74 "
        "targeted VST3 parameter isolation passed",
        flush=True,
    )


def check_explicit_controller_resets(executable, bundle, directory):
    directory.mkdir()

    def bend(value):
        return (value & 0x7F, value >> 7)

    def latest_params(params):
        latest = {}
        for block, param_id, offset, value in params:
            latest[param_id] = (block, offset, value)
        return latest

    with start_worker(executable, bundle, directory, True, observe=True) as worker:
        non_neutral = [
            (0, *bend(12_000), 0, 4),
            (0, 1, 80, 0, 6),
            (0, 0, 90, 0, 7),
            (0, 0, 127, 0, 3),
            (0, *bend(13_000), 1, 4),
            (0, 0, 80, 1, 7),
            (0, 74, 110, 1, 6),
        ]
        pcm, _, _, _ = worker.exchange(0.0, midi_events=non_neutral)
        assert set(pcm) == {0.0}, set(pcm)
        # Reset All Controllers alone is not guaranteed to map in VST3: the
        # fixture intentionally leaves CC121 unmapped, leaving parameters stale.
        pcm, _, _, _ = worker.exchange(0.0, midi_events=[(0, 121, 0, 0, 6)])
        assert set(pcm) == {0.0}, set(pcm)
        _, _, params = decode_observation(worker.snapshot())
        latest = latest_params(params)
        stale = {
            100: 12_000 / 16_383,
            1: 80 / 127,
            200: 90 / 127,
            2: 1.0,
            101: 13_000 / 16_383,
            201: 80 / 127,
            301: 110 / 127,
        }
        for param_id, wanted in stale.items():
            assert abs(latest[param_id][2] - wanted) < 1e-6, (param_id, latest[param_id], wanted)
        # Live CC121 expands to explicit backend-neutral mapped rests before
        # the original CC121, restoring master/member parameters on VST3.
        rests = [
            (0, *bend(8192), 0, 4),
            (0, 1, 0, 0, 6),
            (0, 0, 0, 0, 7),
            (0, 0, 0, 0, 3),
            (0, 11, 127, 0, 6),
            (0, *bend(8192), 1, 4),
            (0, 1, 0, 1, 6),
            (0, 0, 0, 1, 7),
            (0, 0, 0, 1, 3),
            (0, 74, 64, 1, 6),
            (0, 121, 0, 0, 6),
            (0, 121, 0, 1, 6),
        ]
        pcm, _, _, _ = worker.exchange(0.0, midi_events=rests)
        assert set(pcm) == {0.0}, set(pcm)
        _, _, params = decode_observation(worker.snapshot())
        latest = latest_params(params)
        expected = {
            100: 8192 / 16_383,
            1: 0.0,
            200: 0.0,
            2: 0.0,
            101: 8192 / 16_383,
            201: 0.0,
            301: 64 / 127,
        }
        for param_id, wanted in expected.items():
            assert param_id in latest, (param_id, latest)
            assert abs(latest[param_id][2] - wanted) < 1e-6, (param_id, latest[param_id], wanted)
        assert worker.substitutions == 0
    print(
        f"{bundle.stem} instrument: unmapped CC121 left stale state and "
        "expanded live CC121 mapped-controller rests restored master/member parameters",
        flush=True,
    )


def check_retriggered_poly_pressure_keeps_second_voice_expression(executable, bundle, directory):
    directory.mkdir()
    with start_worker(executable, bundle, directory, True, observe=True) as worker:
        retrigger = [
            (0, 60, 100, 0, 1),
            (0, 60, 80, 0, 8),
            (0, 60, 0, 0, 0),
            (0, 60, 100, 0, 1),
            (0, 60, 80, 0, 8),
        ]
        pcm, _, _, _ = worker.exchange(0.0, midi_events=retrigger)
        # The final retriggered note remains held by design, so the fixture
        # instrument renders its gain-scaled tone while pressure is observed.
        assert set(pcm) == {0.125}, set(pcm)
        _, events, params = decode_observation(worker.snapshot())
        expected = [
            (0, 0, 0, 0, 60, 100),
            (0, 0, 2, 0, 60, 80),
            (0, 0, 1, 0, 60, 0),
            (0, 0, 0, 0, 60, 100),
            (0, 0, 2, 0, 60, 80),
        ]
        assert events == expected, events
        assert params == [], params
        assert worker.substitutions == 0
    print(
        f"{bundle.stem} instrument: retriggered note kept both poly-pressure "
        "expressions on the observed worker event list",
        flush=True,
    )


def check_cross_packet_same_pitch(executable, bundle, directory):
    directory.mkdir()
    with start_worker(executable, bundle, directory, True, observe=True) as worker:
        first_packet = [(0, 60, 100, 0, 1)] * 255
        pcm, _, _, _ = worker.exchange(0.0, midi_events=first_packet)
        assert set(pcm) == {0.125}, set(pcm)
        # A 256th held note on the same channel/pitch in the next packet is
        # legal: it must be sent and remembered, not rejected or clamped.
        pcm, _, _, _ = worker.exchange(
            0.0, midi_events=[(0, 60, 101, 0, 1)]
        )
        assert set(pcm) == {0.125}, set(pcm)
        pcm, _, _, _ = worker.exchange(
            0.0,
            midi_events=[(0, 0, 0, 0, 2), (64, 62, 90, 0, 1)],
        )
        assert set(pcm) == {0.125}, set(pcm)
        gain, events, params = decode_observation(worker.snapshot())
        assert abs(gain - 1.0) < 1e-9, gain
        expected = (
            [(0, 0, 0, 0, 60, 100)] * 255
            + [(1, 0, 0, 0, 60, 101)]
            + [(2, 0, 1, 0, 60, 0)] * 256
            + [(2, 64, 0, 0, 62, 90)]
        )
        assert events == expected, (len(events), len(expected))
        assert params == [], params
        assert worker.substitutions == 0
    print(
        f"{bundle.stem} instrument: cross-packet 256th same-pitch voice, "
        "exact 256 releases and trailing note observed passed",
        flush=True,
    )


def check_same_pitch_capacity_boundary(executable, bundle, directory):
    directory.mkdir()
    held_blocks = [255] * 16 + [16]
    assert sum(held_blocks) == 4096
    with start_worker(executable, bundle, directory / "exact", True, observe=True) as worker:
        for count in held_blocks:
            pcm, _, _, _ = worker.exchange(
                0.0, midi_events=[(0, 60, 100, 0, 1)] * count
            )
            assert set(pcm) == {0.125}, set(pcm)
        # 4096 held same-pitch voices need exactly 4096 release slots: fits.
        pcm, _, _, _ = worker.exchange(0.0, midi_events=[(0, 0, 0, 0, 2)])
        assert set(pcm) == {0.0}, set(pcm)
        gain, events, params = decode_observation(worker.snapshot())
        assert abs(gain - 1.0) < 1e-9, gain
        expected = []
        for block, count in enumerate(held_blocks):
            expected.extend((block, 0, 0, 0, 60, 100) for _ in range(count))
        expected.extend((len(held_blocks), 0, 1, 0, 60, 0) for _ in range(4096))
        assert events == expected, (len(events), len(expected))
        assert params == [], params
        assert worker.substitutions == 0

    with start_worker(
        executable,
        bundle,
        directory / "overflow",
        True,
        capture_stderr=True,
        observe=True,
        expected_exit=None,
    ) as worker:
        for count in held_blocks:
            pcm, _, _, _ = worker.exchange(
                0.0, midi_events=[(0, 60, 100, 0, 1)] * count
            )
            assert set(pcm) == {0.125}, set(pcm)
        # 4096 held releases + panic + trailing note = 4097 > 4096: fail closed.
        worker.send_block_no_wait(
            0.0, midi_events=[(0, 0, 0, 0, 2), (64, 62, 90, 0, 1)]
        )
        try:
            rc = worker.process.wait(timeout=2)
        except subprocess.TimeoutExpired:
            worker.process.kill()
            worker.process.wait()
            raise AssertionError(
                "VST3 worker reported success after overflowing 4096 release slots"
            )
        assert rc != 0, "VST3 worker exited successfully after overflowing 4096 release slots"
        text = worker.stderr.read().decode(errors="replace") if worker.stderr else ""
        assert "VST3 MIDI capacity exceeded" in text, text
    print(
        f"{bundle.stem} instrument: 4096 same-pitch held voices fit exactly and "
        "4097 release expansion fails closed passed",
        flush=True,
    )


def check_cross_block_voice_overflow(executable, bundle, directory):
    directory.mkdir()
    held_blocks = [255] * 16 + [16]
    assert sum(held_blocks) == 4096
    with start_worker(
        executable,
        bundle,
        directory,
        True,
        capture_stderr=True,
        observe=True,
    ) as worker:
        for count in held_blocks:
            pcm, _, _, _ = worker.exchange(
                0.0, midi_events=[(0, 60, 100, 0, 1)] * count
            )
            assert set(pcm) == {0.125}, set(pcm)
        # At the 4096-voice limit, skip only the first NoteOn and preserve the
        # following NoteOff in this packet. The fixture tracks same-pitch
        # voices independently, so releasing one leaves 4095 active.
        pcm, _, _, _ = worker.exchange(
            0.0, midi_events=[(0, 60, 100, 0, 1), (64, 60, 0, 0, 0)]
        )
        assert set(pcm) == {0.125}, set(pcm)
        # Drain the remaining 4095 voices: 16 blocks of 255 leave 15 active and
        # the final 15 release the last voices. The observation check below
        # confirms only the overflow packet's NoteOff reached the plug-in.
        for _ in range(16):
            pcm, _, _, _ = worker.exchange(
                0.0, midi_events=[(0, 60, 0, 0, 0)] * 255
            )
            assert set(pcm) == {0.125}, set(pcm)
        pcm, _, _, _ = worker.exchange(
            0.0, midi_events=[(0, 60, 0, 0, 0)] * 15
        )
        assert set(pcm) == {0.0}, set(pcm)
        # A new voice can be admitted after the releases, and panic still clears it.
        pcm, _, _, _ = worker.exchange(0.0, midi_events=[(0, 60, 100, 0, 1)])
        assert set(pcm) == {0.125}, set(pcm)
        pcm, _, _, _ = worker.exchange(0.0, midi_events=[(0, 0, 0, 0, 2)])
        assert set(pcm) == {0.0}, set(pcm)
        gain, events, params = decode_observation(worker.snapshot())
        assert abs(gain - 1.0) < 1e-9, gain
        assert params == [], params
        # Blocks 0..16 hold the 4096 voices; block 17 is the overflow packet,
        # where only the NoteOff at its original offset must be observed.
        overflow_events = [event for event in events if event[0] == 17]
        assert overflow_events == [(17, 64, 1, 0, 60, 0)], overflow_events
        assert sum(1 for event in events if event[2] == 0) == 4096 + 1
        assert sum(1 for event in events if event[2] == 1) == 4097
        assert worker.substitutions == 0
    print(
        f"{bundle.stem} instrument: cross-block overflow dropped only the "
        "over-budget NoteOn while preserving the release and recovery passed",
        flush=True,
    )


def check_cross_block_overflow_with_panic(executable, bundle, directory):
    held_blocks = [255] * 16 + [16]
    assert sum(held_blocks) == 4096
    for label, panic_event in (
        ("panic", (64, 0, 0, 0, 2)),
        ("channel-panic", (64, 0, 0, 0, 5)),
    ):
        subdir = directory / label
        subdir.mkdir(parents=True)
        with start_worker(
            executable,
            bundle,
            subdir,
            True,
            capture_stderr=True,
            observe=True,
        ) as worker:
            for count in held_blocks:
                pcm, _, _, _ = worker.exchange(
                    0.0, midi_events=[(0, 60, 100, 0, 1)] * count
                )
                assert set(pcm) == {0.125}, (label, set(pcm))
            # At the 4096-voice limit the positive NoteOn is omitted before event-budget
            # counting, while the panic still expands to all 4096 held releases.
            pcm, _, _, _ = worker.exchange(
                0.0, midi_events=[(0, 60, 100, 0, 1), panic_event]
            )
            assert set(pcm) == {0.0}, (label, set(pcm))
            # Liveness after the combined overflow+panic packet.
            pcm, _, _, _ = worker.exchange(
                0.0, midi_events=[(0, 64, 100, 0, 1)]
            )
            assert set(pcm) == {0.125}, (label, set(pcm))
            pcm, _, _, _ = worker.exchange(
                0.0, midi_events=[(0, 64, 0, 0, 0)]
            )
            assert set(pcm) == {0.0}, (label, set(pcm))
            gain, events, params = decode_observation(worker.snapshot())
            assert abs(gain - 1.0) < 1e-9, gain
            assert params == [], params
            combined = [event for event in events if event[0] == 17]
            assert len(combined) == 4096, (label, len(combined))
            assert all(
                event[1] == 64
                and event[2] == 1
                and event[3] == 0
                and event[4] == 60
                and event[5] == 0
                for event in combined
            ), (label, combined[:4])
            assert sum(1 for event in events if event[2] == 0) == 4096 + 1
            assert sum(1 for event in events if event[2] == 1) == 4096 + 1
            assert worker.substitutions == 0
        print(
            f"{bundle.stem} instrument: combined 4096-voice overflow + {label} "
            "omitted NoteOn, delivered 4096 releases and stayed live passed",
            flush=True,
        )


def check_overflow_diagnostics_do_not_block_stream(executable, bundle, directory):
    directory.mkdir()
    held_blocks = [255] * 16 + [16]
    assert sum(held_blocks) == 4096
    # stderr is captured but intentionally not drained; per-event synchronous logging would
    # fill the pipe and stall the worker before later exchanges/releases, while the deferred,
    # rate-limited aggregate reports once after the audio reply.
    with start_worker(
        executable,
        bundle,
        directory,
        True,
        capture_stderr=True,
        observe=False,
    ) as worker:
        for count in held_blocks:
            pcm, _, _, _ = worker.exchange(
                0.0, midi_events=[(0, 60, 100, 0, 1)] * count
            )
            assert set(pcm) == {0.125}, set(pcm)
        for _ in range(20):
            pcm, _, _, _ = worker.exchange(
                0.0, midi_events=[(0, 64, 100, 0, 1)] * 255
            )
            assert set(pcm) == {0.125}, set(pcm)
        pcm, _, _, _ = worker.exchange(0.0, midi_events=[(0, 0, 0, 0, 2)])
        assert set(pcm) == {0.0}, set(pcm)
        assert worker.substitutions == 0
    print(
        f"{bundle.stem} instrument: rate-limited drop diagnostics did not block or "
        "delay 5100 dropped NoteOns and final 4096-voice release passed",
        flush=True,
    )


def check_full_stderr_does_not_block_panic_and_clean_exit(
    executable, bundle, directory
):
    directory.mkdir()
    held_blocks = [255] * 16 + [16]
    assert sum(held_blocks) == 4096
    with start_worker(
        executable, bundle, directory, True, full_stderr=True, observe=False
    ) as worker:
        filled_stderr_bytes = worker.full_stderr_bytes
        assert filled_stderr_bytes >= 4096, filled_stderr_bytes
        for count in held_blocks:
            pcm, _, _, _ = worker.exchange(
                0.0, midi_events=[(0, 60, 100, 0, 1)] * count
            )
            assert set(pcm) == {0.125}, set(pcm)
        # Drop-only packet triggers a diagnostic while the inherited stderr pipe is full and
        # undrained; the reporter must not block the realtime/audio thread.
        pcm, _, _, _ = worker.exchange(
            0.0, midi_events=[(0, 64, 100, 0, 1)]
        )
        assert set(pcm) == {0.125}, set(pcm)
        # Panic reply must still complete promptly with stderr still deliberately full.
        pcm, _, _, _ = worker.exchange(0.0, midi_events=[(0, 0, 0, 0, 2)])
        assert set(pcm) == {0.0}, set(pcm)
        assert worker.substitutions == 0
    # Context exit closed stdin and waited: clean worker exit must not join a blocked stderr
    # reporter while the pipe remains full and unread.
    print(
        f"{bundle.stem} instrument: full-stderr ({filled_stderr_bytes} bytes) panic reply "
        "and clean worker exit passed",
        flush=True,
    )


def check_full_stderr_bounds_fatal_error_exit(executable, bundle, directory):
    directory.mkdir()
    held_blocks = [255] * 16 + [16]
    assert sum(held_blocks) == 4096
    with start_worker(
        executable,
        bundle,
        directory,
        True,
        full_stderr=True,
        observe=False,
        expected_exit=None,
    ) as worker:
        filled_stderr_bytes = worker.full_stderr_bytes
        assert filled_stderr_bytes >= 4096, filled_stderr_bytes
        for count in held_blocks:
            pcm, _, _, _ = worker.exchange(
                0.0, midi_events=[(0, 60, 100, 0, 1)] * count
            )
            assert set(pcm) == {0.125}, set(pcm)
        # The over-budget drop publishes a diagnostic while stderr is full and unread.
        pcm, _, _, _ = worker.exchange(
            0.0, midi_events=[(0, 64, 100, 0, 1)]
        )
        assert set(pcm) == {0.125}, set(pcm)
        time.sleep(0.05)
        # Disconnect the reply reader, then request a control reply. The failed reply write
        # is fatal, but the worker must still exit promptly with nonzero status while the
        # inherited stderr pipe stays full and undrained.
        worker.process.stdout.close()
        try:
            os.write(worker.process.stdin.fileno(), bytes([CONTROL]))
        except (BrokenPipeError, OSError):
            pass
        try:
            rc = worker.process.wait(timeout=2)
        except subprocess.TimeoutExpired:
            worker.process.kill()
            worker.process.wait()
            raise AssertionError(
                "fatal worker error exit blocked while inherited stderr was full"
            )
        assert rc != 0, f"worker exited successfully after reply disconnect: {rc}"
    print(
        f"{bundle.stem} instrument: full-stderr ({filled_stderr_bytes} bytes) fatal error "
        "exit bounded and nonzero passed",
        flush=True,
    )


def check_socket_stderr_fatal_diagnostics(executable, bundle, directory):
    directory.mkdir()
    for full in (False, True):
        for nonblocking in (False, True):
            label = f"{'full' if full else 'writable'}-{'nonblocking' if nonblocking else 'blocking'}"
            subdir = directory / label
            subdir.mkdir()
            with start_worker_socket_stderr(
                executable, bundle, subdir, True, full, nonblocking, expected_exit=None
            ) as worker:
                flags_before = worker.socket_flags_before
                establish_3984_held(worker)
                worker.send_block_no_wait(0.0, midi_events=capacity_block(112))
                try:
                    rc = worker.process.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    worker.process.kill()
                    worker.process.wait()
                    raise AssertionError(
                        f"socket stderr {label}: fatal worker exit blocked"
                    )
                assert rc == 1, f"socket stderr {label}: worker exited {rc}"
                flags_after = fcntl.fcntl(worker.socket_write.fileno(), fcntl.F_GETFL)
                assert flags_after == flags_before, (
                    f"socket stderr {label}: shared flags mutated "
                    f"{flags_before:#x} -> {flags_after:#x}"
                )
                if not full:
                    worker.socket_read.settimeout(2)
                    data = worker.socket_read.recv(4096)
                    assert data == (
                        b"Plugin worker error: the plug-in could not be processed "
                        b"(details withheld)\n"
                    ), (label, data)
    print(
        f"{bundle.stem} instrument: writable/full blocking/nonblocking socket stderr "
        "fatal diagnostics, bounded exit and unchanged flags passed",
        flush=True,
    )


def hold_display():
    """Keep one X client connected for the whole run.

    Each editor window has its own connection. When the last client leaves, the X
    server resets and can refuse the next editor, which then never attaches. A
    desktop always has other clients; a bare xvfb-run does not.
    """
    x11 = ctypes.CDLL("libX11.so.6")
    x11.XOpenDisplay.restype = ctypes.c_void_p
    assert x11.XOpenDisplay(None), "no X display for the editor tests"


def wait_for(description, check):
    deadline = time.monotonic() + 2
    while time.monotonic() < deadline:
        if result := check():
            return result
        time.sleep(0.002)
    raise AssertionError(f"Timed out waiting for {description}")


def wait_for_editor(description, worker, block):
    """Poll until the worker, started for this check, has said its editor is open.

    That notice can come back with the very block that asked for the editor.
    """
    def opened():
        if (1, 0) in worker.notice_records:
            return True
        block()

    wait_for(description, opened)


def arm(directory, operation):
    (directory / f"entered-{operation}").unlink(missing_ok=True)
    (directory / f"release-{operation}").unlink(missing_ok=True)
    (directory / f"hold-{operation}").touch()


def wait_entered(directory, operation):
    wait_for(f"{operation} callback", (directory / f"entered-{operation}").exists)


def release(directory, operation):
    (directory / f"release-{operation}").touch()


def check_case(executable, bundle, directory, instrument):
    directory.mkdir()
    with start_worker(executable, bundle, directory, instrument, large_state=True) as worker:
        worker.wet(0.5, note_on=True)
        for _ in range(20):
            arm(directory, "attach")
            worker.wet(0.5, command=1)
            wait_entered(directory, "attach")
            for level in (0.25, 0.5, 0.75, 1.0):
                assert 1 not in worker.wet(level)[2], "attached callback is still held"
            release(directory, "attach")
            wait_for("editor opening", lambda: 1 in worker.wet(0.5)[2])
            if 2 not in worker.wet(0.5, command=2)[2]:
                wait_for("editor closing", lambda: 2 in worker.wet(0.5)[2])

        arm(directory, "format")
        gain = 0.375
        assert worker.wet(0.5, gain, gain=gain)[1] is None
        # A routine report may still be on its way, and the worker asks for the next one
        # only after a later block has collected it. Keep playing, as the app does.
        def formatting():
            assert worker.wet(0.5, gain)[1] is None, "formatting callback is still held"
            return (directory / "entered-format").exists()

        wait_for("format callback", formatting)
        for level in (0.25, 0.75):
            assert worker.wet(level, gain)[1] is None, "formatting callback is still held"
        release(directory, "format")
        report = wait_for("formatted gain", lambda: worker.wet(0.5, gain)[1])
        assert struct.unpack_from("<HId", report) == (1, 0, gain)
        assert report[15:] == b"0.375", report

        arm(directory, "state")
        assert worker.wet(0.5, gain, opcode=STATE)[0] is None
        wait_entered(directory, "state")
        for level in (0.25, 0.75):
            assert worker.wet(level, gain)[0] is None, "state callback is still held"
        release(directory, "state")
        # Poll only the control protocol, as the app does after stopping.
        state = wait_for("state snapshot", lambda: worker.exchange()[1])
        assert len(state) > STATE_PART_BYTES, "fixture did not exercise a multipart reply"
        path = directory / "captured.state"
        path.write_bytes(state)
        print(
            f"{bundle.stem} {'instrument' if instrument else 'effect'}: 20 cycles, "
            f"{worker.blocks} blocks, {worker.late} late, {worker.substitutions} substituted, "
            f"longest PCM reply {worker.worst * 1000:.2f} ms",
            flush=True,
        )
        assert worker.late == worker.substitutions == 0

    with start_worker(
        executable, bundle, directory, instrument, path, expected_exit=None, large_state=True
    ) as worker:
        worker.wet(0.5, gain, note_on=True, command=1)
        wait_for_editor("restored worker editor opening", worker, lambda: worker.wet(0.5, gain))
        worker.process.kill()
        worker.process.wait(timeout=4)
    with start_worker(executable, bundle, directory, instrument, path, large_state=True) as worker:
        worker.wet(0.5, gain, note_on=True, command=1)
        wait_for_editor("editor reopening after crash", worker, lambda: worker.wet(0.5, gain))
    print("  owner-thread formatting, multipart state restore, and crash/reopen passed", flush=True)


def check_latency(executable, bundle, directory):
    directory.mkdir()
    with start_worker(executable, bundle, directory, False, dynamic_latency=True) as worker:
        pid = worker.process.pid
        assert worker.latency == 0
        worker.exchange(0.0, command=1)
        wait_for_editor("dynamic fixture editor opening", worker, lambda: worker.exchange(0.0))
        assert set(worker.exchange(0.5)[0]) == {0.5}

        def change(gain, latency):
            worker.exchange(0.0, gain=gain)
            def updated():
                worker.exchange(0.0)
                return worker.latency == latency
            wait_for(f"new VST3 latency of {latency}", updated)

        change(0.75, 256)
        assert set(worker.exchange(0.0)[0]) == {0.0}
        assert set(worker.exchange(0.0)[0]) == {0.0}
        assert set(worker.exchange(0.25)[0]) == {0.0}
        assert set(worker.exchange(0.0)[0]) == {0.0}
        assert set(worker.exchange(0.0)[0]) == {0.25}
        change(0.5, 0)
        assert set(worker.exchange(0.5)[0]) == {0.5}
        assert worker.process.pid == pid and worker.substitutions == 0
        print(f"{bundle.stem} effect: 0 → 256 → 0 samples, verified PCM and same worker with editor open", flush=True)


def check_edit_feedback(executable, bundle, directory):
    directory.mkdir()
    with start_worker(executable, bundle, directory, False, edit_feedback=True) as worker:
        worker.wet(0.5, command=1)
        reports = []

        def attached():
            # No refresh opcode or input parameter changes: the new value must
            # arrive through the plug-in's own restartComponent notification.
            _, report, _ = worker.wet(0.5)
            if report is not None:
                reports.append(report)
            return reports and all(
                item in worker.notice_records for item in ((1, 0), (4, 0), (5, 0))
            )

        wait_for("editor open, dirty state, begin edit, and parameter rescan", attached)
        assert len(reports) == 1
        assert struct.unpack_from("<HId", reports[0]) == (1, 0, 0.625)
        assert reports[0][15:] == b"0.625", reports

        worker.notice_records.clear()
        worker.exchange(command=2)

        def detached():
            worker.exchange()
            return all(item in worker.notice_records for item in ((2, 0), (5, 0)))

        wait_for("editor close and end edit with no audio", detached)
        assert worker.substitutions == 0
        print(f"{bundle.stem} editor: dirty state, begin/end gestures and parameter rescan passed", flush=True)


def check_window_edit_while_stopped(executable, bundle, directory):
    directory.mkdir()
    # Playing, recording and inside a loop from 4 to 8 quarter notes.
    transport = struct.pack("<BBBB8dQi", 7, 4, 4, 0, 120.0, 4.0, 2.0, 4.0, 4.0, 8.0, 2.0, 4.0, 96_000, 1)
    # kPlaying, kCycleActive and kRecording of the VST3 ProcessContext.
    rolling = 1 << 1 | 1 << 2 | 1 << 3

    def saved():
        state = worker.snapshot()
        assert state[:16] == VST3HOST_STATE_MAGIC, state[:16]
        gain, blocks, samples, flags = struct.unpack_from("<dIII", state, 28)
        return gain, blocks, samples, flags & rolling

    with start_worker(executable, bundle, directory, False, window_edit=True) as worker:
        worker.wet(0.5, transport=transport)
        assert saved() == (1.0, 1, BLOCK, rolling), saved()
        # Stop parks the stream. No stream leaves a gap this long between two blocks.
        time.sleep(0.4)
        worker.exchange(command=1)
        wait_for_editor("editor opening with no audio", worker, worker.exchange)
        # The view turned the gain knob to 0.5 as it opened. This plug-in takes that only in a
        # block with samples: it got one, in which nothing rolled, and the state has the value.
        assert saved() == (0.5, 2, BLOCK, 0), saved()

        # The next block of a stream has its own transport again.
        played = time.monotonic()
        worker.wet(0.5, 0.5, transport=transport)
        # The view turns the knob to 0.75 as it closes, and the save comes at once. It waits
        # until no stream can be playing, then the plug-in gets its block.
        worker.notice_records.clear()
        worker.exchange(command=2)

        def closed():
            if (2, 0) in worker.notice_records:
                return True
            worker.exchange()

        wait_for("editor closing with no audio", closed)
        assert saved() == (0.75, 4, BLOCK, 0), saved()
        assert time.monotonic() - played >= 0.25
        worker.wet(0.5, 0.75, transport=transport)
        assert saved() == (0.75, 5, BLOCK, rolling), saved()
        assert worker.substitutions == 0
        print(f"{bundle.stem} stopped: a knob turned in the editor is in the state saved at once", flush=True)


def check_transport(executable, bundle, directory):
    directory.mkdir()
    with start_worker(executable, bundle, directory, False, transport_echo=True) as worker:
        # Each tuple is a block-start header and the values the actual plug-in must see.
        cases = [
            (1, 4, 4, 120.0, 0.0, 0, 0.0, None),
            (7, 7, 8, 90.0, 6.0, 48_000, 3.5, (2.0, 8.0)),
            (5, 7, 8, 90.0, 2.0, 16_000, 0.0, (2.0, 8.0)),
            (0, 4, 4, 120.0, 0.0, 0, 0.0, None),
        ]
        for flags, num, den, tempo, beats, frame, bar, cycle in cases:
            start, end = cycle or (0.0, 0.0)
            header = struct.pack("<BBBB8dQi", flags, num, den, 0, tempo, beats,
                                 frame / RATE, bar, start, end, start, end, frame, 0)
            pcm = worker.exchange(0.0, transport=header)[0][::2]
            expected = [frame / RATE, beats / 16, tempo / 100, num / 16, den / 16,
                        bar / 16, start / 16, end / 16,
                        bool(flags & 1), bool(flags & 2), bool(flags & 4),
                        bool(cycle), True, True]
            assert all(abs(a - b) < 1e-6 for a, b in zip(pcm, expected)), (pcm[:14], expected)
        print(f"{bundle.stem} transport: start, seek, loop wrap, recording and stop passed", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--worker", type=Path, required=True)
    parser.add_argument("--target-dir", type=Path, required=True)
    parser.add_argument("--shared", action="store_true")
    options = parser.parse_args()
    global SHARED
    SHARED = options.shared
    hold_display()
    manifest = Path(__file__).resolve().parent / "fixtures/rusty-test-vst3/Cargo.toml"
    with tempfile.TemporaryDirectory(prefix="rusty-vst3-editor-test-") as temporary:
        root = Path(temporary)
        for name, features in (("DualComponent", []), ("SingleComponent", ["--features", "single-component"])):
            subprocess.run(
                ["cargo", "build", "--locked", "--manifest-path", str(manifest),
                 "--target-dir", str(options.target_dir.resolve()), *features],
                check=True,
            )
            bundle = root / f"{name}.vst3"
            contents = bundle / "Contents/x86_64-linux"
            contents.mkdir(parents=True)
            shutil.copyfile(options.target_dir / "debug/librusty_slow_view_fixture.so", contents / f"{name}.so")
            for instrument in (False, True):
                check_case(options.worker.resolve(), bundle, root / f"{name}-{instrument}", instrument)
            check_midi_capacity(
                options.worker.resolve(), bundle, root / f"{name}-midi-capacity"
            )
            check_member_expression(
                options.worker.resolve(), bundle, root / f"{name}-member-expression"
            )
            check_explicit_controller_resets(
                options.worker.resolve(), bundle, root / f"{name}-controller-resets"
            )
            check_retriggered_poly_pressure_keeps_second_voice_expression(
                options.worker.resolve(), bundle, root / f"{name}-retrigger-pressure"
            )
            check_cross_packet_same_pitch(
                options.worker.resolve(), bundle, root / f"{name}-cross-packet"
            )
            check_same_pitch_capacity_boundary(
                options.worker.resolve(), bundle, root / f"{name}-same-pitch-capacity"
            )
            check_cross_block_voice_overflow(
                options.worker.resolve(), bundle, root / f"{name}-cross-block-voice"
            )
            check_cross_block_overflow_with_panic(
                options.worker.resolve(), bundle, root / f"{name}-cross-block-panic"
            )
            check_overflow_diagnostics_do_not_block_stream(
                options.worker.resolve(), bundle, root / f"{name}-drop-diagnostics"
            )
            check_full_stderr_does_not_block_panic_and_clean_exit(
                options.worker.resolve(), bundle, root / f"{name}-full-stderr"
            )
            check_full_stderr_bounds_fatal_error_exit(
                options.worker.resolve(), bundle, root / f"{name}-full-stderr-fatal"
            )
            check_socket_stderr_fatal_diagnostics(
                options.worker.resolve(), bundle, root / f"{name}-socket-stderr"
            )
            check_latency(options.worker.resolve(), bundle, root / f"{name}-latency")
            check_transport(options.worker.resolve(), bundle, root / f"{name}-transport")
            check_edit_feedback(options.worker.resolve(), bundle, root / f"{name}-feedback")
            check_window_edit_while_stopped(
                options.worker.resolve(), bundle, root / f"{name}-window-edit"
            )


if __name__ == "__main__":
    main()
