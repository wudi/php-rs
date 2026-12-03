#!/usr/bin/env python3
"""Differential test: php-rs --tokens vs PhpToken::tokenize on php-src test scripts.

usage: diff_lexer.py [php-src dir] [reference php] [-v]
Extracts every --FILE-- section of the .phpt files (plus plain .php files) into a
scratch directory, tokenizes all of them with one reference php process and one
php-rs process per file, and reports files whose output differs, grouped by the
first differing (ours, ref) token-name pair.
"""
import collections, os, re, subprocess, sys, tempfile, pathlib

root = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(root / "scripts"))
import phpt

args = [a for a in sys.argv[1:] if a != "-v"]
verbose = "-v" in sys.argv
src_root = pathlib.Path(args[0] if args else os.environ.get(
    "PHP_SRC", root / "target/php-reference-8.5.14-dev",
))
ref_php = args[1] if len(args) > 1 else phpt.REF
ours = phpt.BIN
if not src_root.is_dir():
    sys.exit(f"php-src directory not found: {src_root}")
dump = root / "scripts" / "dump_tokens.php"

scratch_dir = tempfile.TemporaryDirectory(prefix="lexcorpus-")
scratch = pathlib.Path(scratch_dir.name)
(scratch / "in").mkdir()
(scratch / "ref").mkdir()
files = []  # (original path, scratch input path)
for dirpath, _, names in os.walk(src_root):
    for n in names:
        p = pathlib.Path(dirpath) / n
        if n.endswith(".phpt"):
            m = re.search(rb"^--FILE--\r?\n(.*?)(?=^--[A-Z_]+--\r?$)", p.read_bytes(), re.S | re.M)
            if m:
                out = scratch / "in" / f"{len(files)}.php"
                out.write_bytes(m.group(1))
                files.append((p, out))
        elif n.endswith(".php"):
            out = scratch / "in" / f"{len(files)}.php"
            out.write_bytes(p.read_bytes())
            files.append((p, out))

inputs = [str(f) for _, f in files]
for i in range(0, len(inputs), 500):
    subprocess.run([ref_php, "-n", str(dump), "--batch", str(scratch / "ref"), *inputs[i:i + 500]],
                   check=True, capture_output=True)

groups = collections.defaultdict(list)
bad = 0
for orig, f in files:
    a = subprocess.run([ours, "--tokens", str(f)], capture_output=True).stdout
    b = (scratch / "ref" / (f.name + ".ref")).read_bytes()
    if a == b:
        continue
    bad += 1
    la, lb = a.split(b"\n"), b.split(b"\n")
    for x, y in zip(la, lb):
        if x != y:
            key = (b"/".join(x.split(b"\t")[1:2]).decode(), b"/".join(y.split(b"\t")[1:2]).decode())
            groups[key].append((orig, x.decode(errors="replace"), y.decode(errors="replace")))
            break
    else:
        groups[("length",)].append((orig, str(len(la)), str(len(lb))))

for key, items in sorted(groups.items(), key=lambda kv: -len(kv[1])):
    print(f"== {key}: {len(items)} files")
    for orig, x, y in items[: (len(items) if verbose else 2)]:
        print(f"  {orig}\n    ours: {x}\n    ref:  {y}")
print(f"{len(files) - bad}/{len(files)} files match")
sys.exit(1 if bad else 0)
