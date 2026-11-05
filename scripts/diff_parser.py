#!/usr/bin/env python3
"""Differential test: php-rs --check vs `php -l` on php-src test scripts.

usage: diff_parser.py [php-src dir] [reference php]
Extracts every --FILE-- section of the .phpt files (plus plain .php files) into a
scratch directory, checks each with both binaries, and reports files where the
accept/reject verdicts disagree. Intentional syntax-error tests are expected to
be rejected by both.
"""
import os, pathlib, re, subprocess, sys, tempfile

args = sys.argv[1:]
src_root = pathlib.Path(args[0] if args else "/Users/eagle/Sourcecode/php-src")
ref_php = args[1] if len(args) > 1 else "/opt/homebrew/bin/php"
root = pathlib.Path(__file__).resolve().parent.parent
ours = root / "target" / "release" / "php-rs"

scratch = pathlib.Path(tempfile.mkdtemp(prefix="parsecorpus-"))
files = []
for dirpath, _, names in os.walk(src_root):
    for n in names:
        p = pathlib.Path(dirpath) / n
        try:
            data = p.read_bytes()
        except OSError:
            # Dangling symlinks and files removed mid-walk are test debris.
            continue
        if n.endswith(".phpt"):
            m = re.search(rb"^--FILE--\r?\n(.*?)(?=^--[A-Z_]+--\r?$)", data, re.S | re.M)
            if m:
                out = scratch / f"{len(files)}.php"
                out.write_bytes(m.group(1))
                files.append((p, out))
        elif n.endswith(".php"):
            out = scratch / f"{len(files)}.php"
            out.write_bytes(data)
            files.append((p, out))

print(f"{len(files)} files -> {scratch}")
agree = disagree = 0
diffs = []
for orig, f in files:
    ours_ok = subprocess.run([str(ours), "--check", str(f)], capture_output=True).returncode == 0
    ref_ok = subprocess.run([ref_php, "-n", "-l", str(f)], capture_output=True).returncode == 0
    if ours_ok == ref_ok:
        agree += 1
    else:
        disagree += 1
        diffs.append((orig, "ours-rejects-ref-accepts" if ref_ok else "ours-accepts-ref-rejects"))

print(f"agree {agree}, disagree {disagree}")
for orig, kind in diffs:
    print(f"  {kind}: {orig}")
