#!/usr/bin/env python3
"""Differential .phpt runner: the --FILE-- section of each test is run through
php-rs and the reference php (in the test's own directory, so includes resolve);
merged stdout+stderr must match byte for byte.

usage: diff_phpt.py [-j N] [-v] [-o failures.txt] DIR_OR_FILE...
env:   REF_PHP (default /usr/bin/php), PHP_RS (default target/release/php-rs)
"""
import argparse, os, re, subprocess, sys, tempfile
from concurrent.futures import ThreadPoolExecutor

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
BIN = os.environ.get("PHP_RS", os.path.join(ROOT, "target/release/php-rs"))
REF = os.environ.get("REF_PHP", "/usr/bin/php")
# sections that need a SAPI or harness feature we don't emulate
UNSUPPORTED = {"POST", "POST_RAW", "GET", "COOKIE", "CGI", "STDIN", "ENV", "ARGS",
               "PUT", "GZIP_POST", "DEFLATE_POST", "FILE_EXTERNAL",
               "PHPDBG", "CAPTURE_STDIO", "EXTENSIONS", "REDIRECTTEST", "FILEEOF"}


def sections(path):
    secs, cur = {}, None
    with open(path, "rb") as f:
        for line in f:
            m = re.match(rb"^--([A-Z_]+)--\r?\n?$", line)
            if m:
                cur = m.group(1).decode()
                secs[cur] = b""
            elif cur:
                secs[cur] += line
    return secs


def run(cmd, cwd):
    try:
        p = subprocess.run(cmd, cwd=cwd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                           stdin=subprocess.DEVNULL, timeout=10)
        return p.stdout
    except subprocess.TimeoutExpired:
        return b"<timeout>"


def check(path):
    try:
        secs = sections(path)
    except OSError:
        return ("skip", path, "")
    if "FILE" not in secs or UNSUPPORTED & secs.keys():
        return ("skip", path, "")
    d = os.path.dirname(os.path.abspath(path))
    base = os.path.basename(path)[:-5]
    # write next to the test so relative includes and __DIR__ behave
    fd, tmp = tempfile.mkstemp(prefix=base + ".", suffix=".php", dir=d)
    try:
        os.write(fd, secs["FILE"])
        os.close(fd)
        if "SKIPIF" in secs:
            sk = tmp[:-4] + ".skip.php"
            with open(sk, "wb") as f:
                f.write(secs["SKIPIF"])
            out = run([REF, "-n", sk], d)
            os.unlink(sk)
            if out.lstrip().lower().startswith(b"skip"):
                return ("skip", path, "")
        ini = []
        for line in secs.get("INI", b"").decode("utf-8", "replace").splitlines():
            line = line.strip()
            if line and not line.startswith(";") and "=" in line:
                ini += ["-d", line.replace("{PWD}", d)]
        ref = run([REF, "-n", "-d", "display_errors=1"] + ini + [tmp], d)
        got = run([BIN] + ini + ["--run", tmp], d)
    finally:
        if os.path.exists(tmp):
            os.unlink(tmp)
    if ref == got:
        return ("pass", path, "")
    # first differing line, for triage
    rl = [l for l in ref.split(b"\n") if l.strip()]
    gl = [l for l in got.split(b"\n") if l.strip()]
    for i in range(max(len(rl), len(gl))):
        a = rl[i] if i < len(rl) else b"<eof>"
        b = gl[i] if i < len(gl) else b"<eof>"
        if a != b:
            first = "ref: %r\n      got: %r" % (a[:160], b[:160])
            break
    else:
        first = ""
    return ("fail", path, first)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("paths", nargs="+")
    ap.add_argument("-j", type=int, default=os.cpu_count())
    ap.add_argument("-v", action="store_true", help="print each failure's first diff")
    ap.add_argument("-o", help="write failing test paths here")
    a = ap.parse_args()
    files = []
    for p in a.paths:
        if os.path.isdir(p):
            for dp, _, fs in os.walk(p):
                files += [os.path.join(dp, f) for f in fs if f.endswith(".phpt")]
        else:
            files.append(p)
    files.sort()
    with ThreadPoolExecutor(a.j) as ex:
        res = list(ex.map(check, files))
    n = {"pass": 0, "fail": 0, "skip": 0}
    fails = []
    for st, p, first in res:
        n[st] += 1
        if st == "fail":
            fails.append(p)
            if a.v:
                print("FAIL", p, "\n      " + first)
    if a.o:
        with open(a.o, "w") as f:
            f.write("\n".join(fails) + "\n")
    print("passed %(pass)d, failed %(fail)d, skipped %(skip)d" % n)


if __name__ == "__main__":
    main()
