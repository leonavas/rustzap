#!/usr/bin/env python3
"""Makes src/proto/*.rs from the .proto files of whatsmeow, cut down by schema.txt.

Usage: python3 tools/gen_proto.py            (makes the Rust files)
       python3 tools/gen_proto.py --proto DIR (makes the cut .proto files, to compare codecs)
"""
import glob
import os
import re
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
PROTO = os.path.join(HERE, "../../parity/build/whatsmeow/proto")
OUT = os.path.join(HERE, "../src/proto")
SCHEMA = os.path.join(HERE, "schema.txt")

SCALARS = {
    "string": "String", "bytes": "Vec<u8>", "bool": "bool",
    "int32": "i32", "int64": "i64", "uint32": "u32", "uint64": "u64",
    "float": "f32", "double": "f64", "fixed32": "Fixed32", "sfixed32": "Sfixed32",
}
KEYWORDS = {"static", "async", "await", "dyn", "impl", "trait", "loop", "self", "where", "yield", "type", "ref", "match", "move", "final", "override", "use", "mod", "fn", "enum", "struct", "in", "box"}


class Msg:
    def __init__(self, pkg, path):
        self.pkg, self.path, self.fields = pkg, path, []


def snake(name):
    for a, b in (("JIDs", "Jids"), ("IDs", "Ids"), ("URLs", "Urls")):
        name = name.replace(a, b)
    name = re.sub(r"([A-Z]+)([A-Z][a-z])", r"\1_\2", name)
    name = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", name).lower()
    return name + "_" if name in KEYWORDS else name


def go_name(name):
    return "".join(p[:1].upper() + p[1:] for p in name.split("_"))


def parse(path, msgs, enums):
    src = re.sub(r"//[^\n]*|/\*.*?\*/", "", open(path).read(), flags=re.S)
    toks = re.findall(r'"[^"]*"|[A-Za-z_][\w.]*|-?\d+|[{}=;\[\],<>()]', src)
    pkg, stack, i = None, [], 0
    while i < len(toks):
        t = toks[i]
        if t == "package":
            pkg = toks[i + 1]
            i += 3
        elif t in ("syntax", "import", "option", "map", "reserved", "extensions"):
            while toks[i] != ";":
                i += 1
            i += 1
        elif t == "message" and toks[i + 2] == "{":
            name = [n for k, n in stack if k == "message"] + [toks[i + 1]]
            stack.append(("message", toks[i + 1]))
            msgs[pkg + "." + ".".join(name)] = Msg(pkg, name)
            i += 3
        elif t == "oneof" and toks[i + 2] == "{":
            stack.append(("oneof", None))
            i += 3
        elif t == "enum" and toks[i + 2] == "{":
            name = [n for k, n in stack if k == "message"] + [toks[i + 1]]
            vals, i = [], i + 3
            while toks[i] != "}":
                vals.append((toks[i], int(toks[i + 2])))
                while toks[i] != ";":
                    i += 1
                i += 1
            enums[pkg + "." + ".".join(name)] = (pkg, name, vals)
            i += 1
        elif t == "}":
            stack.pop()
            i += 1
        elif t == ";":
            i += 1
        else:
            label = "optional"
            if t in ("optional", "required", "repeated"):
                label = t
                i += 1
            typ, name, num = toks[i], toks[i + 1], int(toks[i + 3])
            packed = False
            i += 4
            while toks[i] != ";":
                packed |= toks[i] == "packed"
                i += 1
            i += 1
            cur = ".".join(n for k, n in stack if k == "message")
            msgs[pkg + "." + cur].fields.append((label, typ, name, num, packed))


def resolve(typ, msg, table):
    scope = [msg.pkg] + msg.path
    while scope:
        full = ".".join(scope + [typ])
        if full in table:
            return full
        scope.pop()
    return typ if typ in table else None


def load():
    msgs, enums = {}, {}
    for path in sorted(glob.glob(PROTO + "/wa*/*.proto")):
        parse(path, msgs, enums)
    return msgs, enums


def read_schema():
    """Each line: `Package.Message: field field ...`, or `Package.Message: *` for all fields."""
    keep, mods = {}, {}
    for line in open(SCHEMA):
        line = line.split("#")[0].strip()
        if not line:
            continue
        if line.startswith("module "):
            _, pkg, mod = line.split()
            mods[pkg] = mod
            continue
        name, fields = line.split(":", 1)
        keep[name.strip()] = fields.split()
    return keep, mods


def rust_name(path):
    return "".join(p[:1].upper() + p[1:] for p in path)


def build():
    msgs, enums = load()
    keep, mods = read_schema()
    out, used = {}, []
    for full, wanted in keep.items():
        msg = msgs[full]
        names = {f[2] for f in msg.fields}
        if wanted != ["*"]:
            missing = set(wanted) - names
            if missing:
                sys.exit(f"{full}: fields that do not exist {sorted(missing)}")
        fields = []
        for label, typ, name, num, packed in msg.fields:
            if wanted != ["*"] and name not in wanted:
                continue
            if typ in SCALARS:
                fields.append((label, "scalar", typ, name, num, packed))
                continue
            e = resolve(typ, msg, enums)
            if e:
                if e not in used:
                    used.append(e)
                fields.append((label, "enum", e, name, num, packed))
                continue
            m = resolve(typ, msg, msgs)
            if m in keep:
                fields.append((label, "message", m, name, num, packed))
            elif wanted != ["*"]:
                sys.exit(f"{full}.{name}: {m} is not in the schema")
        out[full] = (msg, sorted(fields, key=lambda f: f[4]))
    return out, used, msgs, enums, mods


def emit_rust():
    out, used, msgs, enums, mods = build()
    files = {}
    for full, (msg, fields) in out.items():
        mod = mods[msg.pkg]
        lines = files.setdefault(mod, {"msgs": [], "enums": []})
        body = []
        for label, kind, typ, name, num, packed in fields:
            if kind == "scalar":
                ty = SCALARS[typ]
            elif kind == "enum":
                ty = "i32"
            else:
                target = msgs[typ]
                ty = rust_name(target.path)
                if mods[target.pkg] != mod:
                    ty = f"super::{mods[target.pkg]}::{ty}"
            if label == "repeated":
                ty = f"Packed<{ty}>" if packed else f"Vec<{ty}>"
            else:
                ty = f"Option<Box<{ty}>>" if kind == "message" else f"Option<{ty}>"
            body.append(f"        {num} => {snake(name)}: {ty},")
        lines["msgs"].append("message! {\n    pub struct " + rust_name(msg.path) + " {\n" + "\n".join(body) + "\n    }\n}\n")
    for full in used:
        pkg, path, vals = enums[full]
        lines = files.setdefault(mods[pkg], {"msgs": [], "enums": []})
        body = "\n".join(f"        {n if not n[0].isdigit() else '_' + n} = {v}," for n, v in vals)
        lines["enums"].append("constants! {\n    pub enum " + rust_name(path) + " {\n" + body + "\n    }\n}\n")
    for mod, parts in files.items():
        head = (
            "// This Source Code Form is subject to the terms of the Mozilla Public\n"
            "// License, v. 2.0. If a copy of the MPL was not distributed with this\n"
            "// file, You can obtain one at http://mozilla.org/MPL/2.0/.\n\n"
            "// Made by tools/gen_proto.py from the .proto files of whatsmeow. Do not edit.\n\n"
        )
        text = "\n".join(parts["enums"] + parts["msgs"])
        uses = [n for n in ("Fixed32", "Packed", "Sfixed32") if re.search(rf"\b{n}\b", text)]
        if len(uses) == 1:
            head += f"use super::wire::{uses[0]};\n\n"
        elif uses:
            head += "use super::wire::{" + ", ".join(uses) + "};\n\n"
        with open(os.path.join(OUT, mod + ".rs"), "w") as f:
            f.write(head + text)
    print({m: (len(p["msgs"]), len(p["enums"])) for m, p in files.items()}, sum(len(f) for _, f in out.values()), "fields")


def emit_proto(directory):
    out, used, msgs, enums, mods = build()
    text = ['syntax = "proto2";', "package pruned;"]
    ref = lambda full: rust_name((msgs.get(full).path if full in msgs else enums[full][1])) + "_" + full.split(".")[0]
    for full in used:
        pkg, path, vals = enums[full]
        text.append(f"enum {ref(full)} {{ option allow_alias = false; " + " ".join(f"{ref(full)}_{n} = {v};" for n, v in vals) + " }")
    for full, (msg, fields) in out.items():
        text.append(f"message {ref(full)} {{")
        for label, kind, typ, name, num, packed in fields:
            ty = typ if kind == "scalar" else ref(typ)
            label = "repeated" if label == "repeated" else "optional"
            text.append(f"  {label} {ty} {snake(name)} = {num}{' [packed=true]' if packed else ''};")
        text.append("}")
    with open(os.path.join(directory, "pruned.proto"), "w") as f:
        f.write("\n".join(text).replace("option allow_alias = false; ", ""))


if __name__ == "__main__":
    if len(sys.argv) > 2 and sys.argv[1] == "--proto":
        emit_proto(sys.argv[2])
    else:
        emit_rust()
