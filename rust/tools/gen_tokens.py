#!/usr/bin/env python3
"""Makes src/binary/tokens.rs from binary/token/token.go of whatsmeow."""
import os
import re

HERE = os.path.dirname(os.path.abspath(__file__))
SRC = os.path.join(HERE, "../../parity/build/whatsmeow/binary/token/token.go")
OUT = os.path.join(HERE, "../src/binary/tokens.rs")

src = open(SRC).read()
version = re.search(r"DictVersion = (\d+)", src).group(1)
single = re.findall(r'"([^"]*)"', re.search(r"SingleByteTokens = .*?\{(.*?)\}\n", src, re.S).group(1))
body = re.search(r"DoubleByteTokens = .*?\{\n?(.*?)\n\)", src, re.S).group(1)
double = [re.findall(r'"([^"]*)"', d) for d in re.findall(r"\{([^{}]*)\}", body)]
assert len(double) == 4 and all(len(d) == 256 for d in double), [len(d) for d in double]
tokens = single + [t for d in double for t in d]
assert all(re.fullmatch(r"[ -~]*", t) and "\\" not in t for t in tokens)

offsets, pos = [0], 0
for t in tokens:
    pos += len(t)
    offsets.append(pos)
assert pos < 65536

first = {}
for i, t in enumerate(tokens):
    if t:
        # A single byte goes before a pair; of repeated pairs the last one counts, as in the map in Go.
        if i < len(single) or first.get(t, len(tokens)) >= len(single):
            first[t] = i
longest = max(map(len, first))
SLOTS = 4096


def slot(text):
    # The same as in `token::find`.
    h = 0x811C9DC5
    for b in text.encode():
        h = (h ^ b) * 0x01000193 & 0xFFFFFFFF
    return (h ^ h >> 15) % SLOTS


hashed = [0] * SLOTS
for text, index in first.items():
    at = slot(text)
    while hashed[at]:
        at = (at + 1) % SLOTS
    hashed[at] = index + 1


def table(name, values):
    rows = [", ".join(map(str, values[i:i + 20])) for i in range(0, len(values), 20)]
    return f"pub(super) static {name}: [u16; {len(values)}] = [\n    " + ",\n    ".join(rows) + ",\n];\n"


blob = "".join(tokens)
lines = [blob[i:i + 100] for i in range(0, len(blob), 100)]
with open(OUT, "w") as f:
    f.write("// This Source Code Form is subject to the terms of the Mozilla Public\n// License, v. 2.0. If a copy of the MPL was not distributed with this\n// file, You can obtain one at http://mozilla.org/MPL/2.0/.\n\n")
    f.write("// Made by tools/gen_tokens.py from whatsmeow. Do not edit.\n\n#![cfg_attr(rustfmt, rustfmt_skip)]\n\n")
    f.write(f"pub const DICT_VERSION: u8 = {version};\npub(super) const SINGLE_COUNT: usize = {len(single)};\npub(super) const LONGEST: usize = {longest};\n\n")
    f.write("pub(super) static BLOB: &str = concat!(\n" + "".join(f'    "{l}",\n' for l in lines) + ");\n\n")
    f.write(table("OFFSETS", offsets) + "\n" + table("HASHED", hashed))
print(len(single), len(tokens), len(first), pos, longest)
