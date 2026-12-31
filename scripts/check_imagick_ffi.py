#!/usr/bin/env python3
"""Compare the imagick Rust FFI declarations with the C prototypes.

Reads every `extern "C"` declaration in the imagick module and checks arity
and the ABI class (pointer, integer width, float width) of each parameter and
result against the prototypes clang reports for the installed MagickWand
headers and the C shim.
"""

from __future__ import annotations

import json
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
MODULE = ROOT / "crates/php-engine/src/builtins/imagick"
SHIM = ROOT / "crates/php-engine/third_party/imagick/imagick_shim.c"

RUST = {
    "c_char": "i8", "u8": "i8", "i8": "i8",
    "c_short": "i16", "u16": "i16", "i16": "i16",
    "c_int": "i32", "c_uint": "i32", "i32": "i32", "u32": "i32",
    "c_long": "i64", "c_ulong": "i64", "i64": "i64", "u64": "i64",
    "usize": "i64", "isize": "i64",
    "c_float": "f32", "f32": "f32", "c_double": "f64", "f64": "f64",
}
C = {
    "_Bool": "i8", "char": "i8", "short": "i16", "int": "i32",
    "long": "i64", "long long": "i64", "float": "f32", "double": "f64",
    "void": "void",
}


def rust_class(ty: str) -> str:
    ty = ty.strip()
    if ty.startswith("*") or 'extern "C" fn' in ty:
        return "ptr"
    ty = ty.removeprefix("std::ffi::")
    return RUST.get(ty, ty)


def split_top(text: str) -> list[str]:
    parts, depth, cur = [], 0, ""
    for ch in text:
        if ch in "(<":
            depth += 1
        elif ch in ")>" and not cur.endswith("-"):
            depth -= 1
        if ch == "," and depth == 0:
            parts.append(cur.strip())
            cur = ""
        else:
            cur += ch
    if cur.strip():
        parts.append(cur.strip())
    return parts


def rust_decls() -> dict[str, tuple[list[str], str]]:
    decls = {}
    for path in sorted(MODULE.glob("*.rs")):
        text = re.sub(r"//.*", "", path.read_text())
        for block in re.findall(r'unsafe extern "C" \{(.*?)\n\}', text, re.S):
            for decl in block.split(";"):
                decl = " ".join(decl.split())
                if not decl:
                    continue
                m = re.fullmatch(r"(?:pub(?:\([^)]*\))? )?fn (\w+)\((.*)\)(?: -> (.+))?", decl)
                if not m:
                    raise SystemExit(f"cannot parse: {decl}")
                args = [rust_class(a.split(":", 1)[1]) for a in split_top(m.group(2))]
                decls[m.group(1)] = (args, rust_class(m.group(3)) if m.group(3) else "void")
    return decls


def c_decls():
    flags = subprocess.check_output(["pkg-config", "--cflags", "MagickWand"], text=True).split()
    raw = subprocess.check_output(
        ["clang", "-fsyntax-only", "-Xclang", "-ast-dump=json", *flags, str(SHIM)]
    )
    funcs, typedefs = {}, {}
    for node in json.loads(raw)["inner"]:
        kind, name = node.get("kind"), node.get("name")
        if kind == "FunctionDecl":
            funcs[name] = node
        elif kind == "TypedefDecl":
            t = node["type"]
            inner = json.dumps(node.get("inner", []))
            if '"EnumType"' in inner:
                typedefs[name] = "int"
            else:
                typedefs[name] = t.get("desugaredQualType", t["qualType"])
    return funcs, typedefs


def c_class(t: dict, typedefs: dict) -> str:
    ty = t.get("desugaredQualType", t["qualType"])
    for _ in range(10):
        if "*" in ty or "[" in ty:
            return "ptr"
        ty = " ".join(w for w in ty.split() if w not in ("const", "volatile", "restrict"))
        if ty.startswith("enum "):
            return "i32"
        base = " ".join(w for w in ty.split() if w not in ("unsigned", "signed")) or "int"
        if base in C:
            return C[base]
        if ty not in typedefs or typedefs[ty] == ty:
            break
        ty = typedefs[ty]
    return ty


def main() -> int:
    funcs, typedefs = c_decls()
    decls = rust_decls()
    errors = 0
    for name, (args, ret) in sorted(decls.items()):
        node = funcs.get(name)
        if node is None:
            print(f"{name}: no C prototype")
            errors += 1
            continue
        c_args = [c_class(p["type"], typedefs) for p in node.get("inner", []) if p.get("kind") == "ParmVarDecl"]
        qual = node["type"]["qualType"]
        c_ret = c_class({"qualType": qual[: qual.index("(")]}, typedefs)
        if (args, ret) != (c_args, c_ret):
            print(f"{name}: rust ({', '.join(args)}) -> {ret}; C {qual}")
            errors += 1
    print(f"checked {len(decls)} declarations, {errors} mismatches")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
