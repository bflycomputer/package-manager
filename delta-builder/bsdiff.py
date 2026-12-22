from __future__ import annotations

import os
import re
import struct
import tarfile
from compression import zstd
from concurrent.futures import ThreadPoolExecutor
from contextlib import nullcontext
from io import BytesIO
from threading import Lock

from bsdiff4 import core


HEADER = struct.Struct("<4Q")
ENTRY = struct.Struct("<3Q")
LARGE = 64 * 1024**2
MAX_MEMORY = 10 * 1024**3


def _members(tar: bytes) -> list[tuple[str, int, int]]:
    with tarfile.open(fileobj=BytesIO(tar), mode="r:") as archive:
        members = archive.getmembers()
    starts = [0, *(member.offset for member in members[1:]), len(tar)]
    return [(member.name, *span) for member, span in zip(members, zip(starts, starts[1:]))]


def _unversioned(name: str) -> str:
    return re.sub(r"\d+(\.\d+)+[\w.+~-]*|(?<=-)[0-9a-f]{16}", "", name)


def _pairs(old: bytes, new: bytes) -> list[tuple[int, int, int, int]]:
    exact = {}
    similar: dict[str, list[tuple[int, int]]] = {}
    for name, start, end in _members(old):
        exact[name] = (start, end)
        similar.setdefault(_unversioned(name), []).append((start, end))
    pairs = []
    for name, start, end in _members(new):
        source = exact.get(name) or min(
            similar.get(_unversioned(name), [(0, 0)]),
            key=lambda span: abs((span[1] - span[0]) - (end - start)),
        )
        pairs.append((*source, start, end))
    return pairs


def make(old: bytes, new: bytes) -> bytes:
    large = Lock()

    def compare(pair: tuple[int, int, int, int]) -> tuple[bytes, bytes, bytes]:
        start, end, new_start, new_end = pair
        before, after = old[start:end], new[new_start:new_end]
        if before == after:
            return ENTRY.pack(start, len(after), 0), bytes(len(after)), b""
        if 18 * len(before) + 3 * len(after) + len(old) + len(new) > MAX_MEMORY:
            before = b""
        with large if len(before) > LARGE else nullcontext():
            control, diff, extra = core.diff(before, after)
        entries = []
        for i in range(0, len(control), 24):
            add, copy, seek = (core.decode_int64(control[i + j : i + j + 8]) for j in (0, 8, 16))
            entries.append(ENTRY.pack(start, add, copy))
            start += add + seek
        return b"".join(entries), diff, extra

    with ThreadPoolExecutor(os.cpu_count()) as executor:
        parts = zip(*executor.map(compare, _pairs(old, new)))
    streams = [zstd.compress(b"".join(part), level=19) for part in parts]
    return HEADER.pack(*map(len, streams), len(new)) + b"".join(streams)


def apply(old: bytes, delta: bytes) -> bytes:
    *lengths, _ = HEADER.unpack_from(delta)
    streams, offset = [], HEADER.size
    for length in lengths:
        streams.append(zstd.decompress(delta[offset : offset + length]))
        offset += length
    entries, diff, extra = streams
    control, position = [], 0
    for start, add, copy in ENTRY.iter_unpack(entries):
        control += [0, 0, start - position, add, copy, 0]
        position = start + add
    return core.patch(old, b"".join(map(core.encode_int64, control)), diff, extra)
