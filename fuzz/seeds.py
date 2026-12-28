#!/usr/bin/env python3
"""Write the inputs the `receiver` fuzzer starts from: made-up transmissions.

usage: seeds.py DIR

A file is an `Input` of fuzz_targets/receiver.rs as the `arbitrary` crate reads
it. To see one as the target does: cargo fuzz fmt receiver FILE
"""

import struct
import sys
from pathlib import Path


def items(encoded):
    """A Vec: each item follows a 1, and a 0 ends it."""
    return b"".join(b"\1" + item for item in encoded) + b"\0"


def part(variant, body):
    """A Part: its place among the five kinds, spread over 32 bits."""
    return struct.pack("<I", -(-(variant << 32) // 5)) + body


def frame(sync, symbols):
    return part(0, bytes([sync]) + items(struct.pack("b", s) for s in symbols))


def real(lsf, number, keep=0):
    lsd = bytes(range(28))
    return part(1, struct.pack("<B28sHBB", lsf, lsd, number, number % 6, keep))


def over(frames, skip=0, keep=0xFFFF, damage=()):
    changed = items(struct.pack("<Hb", at, symbol) for at, symbol in damage)
    return part(2, struct.pack("<BHH", frames - 1, skip, keep) + changed)


def silence(forty_samples):
    return part(4, bytes([forty_samples]))


def seed(parts, offset=0):
    # Level 127 is full scale.
    return items(parts) + struct.pack("<bB", offset, 127)


SYMBOLS = (3, 1, -1, -3)
SEEDS = {
    "over": seed([over(12)]),
    "late-off-frequency": seed([over(12, skip=3 * 192 + 50), silence(200)], offset=25),
    "interrupted": seed([over(8, keep=5 * 192), silence(255), over(6, skip=192)]),
    "damaged": seed([over(6, damage=[(i * 97, 3) for i in range(12)])]),
    "frames": seed([real(1, 0), real(0, 0), real(0, 1), real(0, 0x8002, keep=90)]),
    "noise": seed([frame(s, [SYMBOLS[i * i % 7 % 4] for i in range(184)]) for s in (0, 2)]),
}

folder = Path(sys.argv[1])
folder.mkdir(parents=True, exist_ok=True)
for name, data in SEEDS.items():
    (folder / name).write_bytes(data)
