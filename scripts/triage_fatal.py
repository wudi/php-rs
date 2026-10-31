#!/usr/bin/env python3
"""Triage a php-src test directory: for every `.phpt` whose `--FILE--` both
interpreters accept syntactically, report whether the reference and php-rs
agree byte for byte, and in particular the cases where the reference produces a
fatal error (compile/link time) and php-rs does not.

`scripts/phpt.py` calls such a case `stale` when the test's own expectation is
also wrong, which hides "we accept code Zend rejects". This script looks at the
two interpreters directly and ignores `--EXPECT--`.

Usage:
  scripts/triage_fatal.py DIR... [--only-silent] [-j N]

Output: one line per differing test:
  SILENT   ref fatal, php-rs clean
  MISSING  ref non-fatal, php-rs fatal
  DIFF     both same fatality, output differs
Followed by a summary and, with `--only-silent`, just the names.
"""
import fcntl
import os
import subprocess
import sys
from concurrent.futures import ThreadPoolExecutor

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import phpt  # noqa: E402

TIMEOUT = 30


def run(interp, src, cwd, name, args):
    path = os.path.join(cwd, name + ".php")
    with open(path, "wb") as f:
        f.write(src)
    cmd = [interp] + args + [path]
    try:
        p = subprocess.run(cmd, cwd=cwd, capture_output=True, timeout=TIMEOUT)
        return p.stdout + p.stderr, p.returncode
    except subprocess.TimeoutExpired:
        return b"<timeout>", -1
    finally:
        os.unlink(path)


def one(path):
    try:
        secs = phpt.sections(path)
    except Exception:
        return None
    src = secs.get(b"FILE")
    if not src:
        return None
    if phpt.missing_extension(secs):
        return None
    d = os.path.dirname(path)
    name = os.path.splitext(os.path.basename(path))[0]
    with open(path, "rb") as f:
        fcntl.flock(f.fileno(), fcntl.LOCK_EX)
        try:
            ref, rrc = run(phpt.REF, src, d, name, ["-n"])
            got, grc = run(phpt.BIN, src, d, name, ["--run"])
        finally:
            fcntl.flock(f.fileno(), fcntl.LOCK_UN)
    rel = os.path.relpath(path)
    return name, rel, ref, rrc, got, grc


def fatal(out):
    return b"Fatal error" in out or b"Parse error" in out


def main(argv):
    argv = [a for a in argv if a != "--only-silent"]
    only_silent = "--only-silent" in sys.argv[1:]
    jobs = 8
    dirs = []
    it = iter(argv)
    for a in it:
        if a == "-j":
            jobs = int(next(it))
        else:
            dirs.append(a)
    files = phpt.collect(dirs)
    silent = []
    counts = {"same": 0, "SILENT": 0, "MISSING": 0, "DIFF": 0}
    with ThreadPoolExecutor(max_workers=jobs) as ex:
        for r in ex.map(one, files):
            if r is None:
                continue
            name, rel, ref, rrc, got, grc = r
            if ref == got and rrc == grc:
                counts["same"] += 1
                continue
            if fatal(ref) and not fatal(got):
                kind = "SILENT"
                silent.append(rel)
            elif fatal(got) and not fatal(ref):
                kind = "MISSING"
            else:
                kind = "DIFF"
            counts[kind] += 1
            if not only_silent:
                first = b""
                for line in got.splitlines():
                    if line.strip():
                        first = line
                        break
                print(f"{kind}\t{rel}\t rc ref={rrc} rs={grc}\t{first.decode(errors='replace')[:120]}")
    if only_silent:
        for n in sorted(silent):
            print(n)
    print(" ".join(f"{k}={v}" for k, v in counts.items()), file=sys.stderr)


if __name__ == "__main__":
    main(sys.argv[1:])
