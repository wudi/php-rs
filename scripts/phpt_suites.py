#!/usr/bin/env python3
"""Per-suite PHPT verdicts for TODO.md's baseline tables.

`phpt.py -o failures.txt` writes failing paths only. The tables in TODO.md
quote pass/skip/stale per suite too, so this runs the same `phpt.check()` over
a whole corpus and writes `verdict<TAB>relative/path` for every test, which
`--table` aggregates the way the tables are grouped.

  scripts/phpt_suites.py /Users/eagle/Sourcecode/php-src verdicts.tsv -j 4
  scripts/phpt_suites.py --table verdicts.tsv
  scripts/phpt_suites.py --table verdicts.tsv --dir ext/dom   # one suite

Same code path as `phpt.py`, only the reporting differs; counts are directly
comparable with a `phpt.py` run of one directory. Run it with the same
`PHP_RS`/`REF_PHP` the corpus run used.
"""
import argparse
import os
import sys
import time
from concurrent.futures import ThreadPoolExecutor

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import phpt  # noqa: E402

VERDICTS = ("pass", "fail", "skip", "stale")


def suite_of(rel):
    """The grouping TODO.md uses: ext/<name>, Zend/tests, tests/<dir>, sapi/<sapi>.

    Only paths at least three components deep get the second-level key, so a
    per-suite run (root `ext/calendar`, paths `tests/x.phpt`) collapses to one
    row instead of one row per test.
    """
    parts = rel.split("/")
    if len(parts) < 3:
        return parts[0]
    if parts[0] in ("Zend", "tests", "sapi", "ext"):
        return parts[0] + "/" + parts[1]
    return parts[0]


def run(root, out, jobs, timeout):
    files = phpt.collect([root])
    if not files:
        sys.exit("no .phpt files under %s" % root)
    phpt.loaded_extensions()  # resolve once, before the threads start
    t0 = time.time()
    with ThreadPoolExecutor(jobs) as ex:
        res = list(ex.map(lambda p: phpt.check(p, timeout, False), files))
    with open(out, "w") as f:
        for st, p, _detail in res:
            f.write("%s\t%s\n" % (st, os.path.relpath(p, root)))
    n = {s: 0 for s in VERDICTS}
    for st, _p, _d in res:
        n[st] += 1
    print("passed %(pass)d, failed %(fail)d, skipped %(skip)d, stale %(stale)d" % n
          + "  (%.1fs)" % (time.time() - t0))


def table(path, only):
    agg = {}
    tot = {s: 0 for s in VERDICTS}
    for line in open(path):
        st, rel = line.rstrip("\n").split("\t", 1)
        key = suite_of(rel)
        row = agg.setdefault(key, {s: 0 for s in VERDICTS})
        row[st] += 1
        tot[st] += 1
    for key, row in sorted(agg.items(), key=lambda kv: (-kv[1]["fail"], kv[0])):
        if only and key != only:
            continue
        print("%-22s pass %5d fail %5d skip %5d stale %5d"
              % (key, row["pass"], row["fail"], row["skip"], row["stale"]))
    if not only:
        print("%-22s pass %5d fail %5d skip %5d stale %5d"
              % ("TOTAL", tot["pass"], tot["fail"], tot["skip"], tot["stale"]))


def main(argv):
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("root", nargs="?", help="php-src directory to run")
    ap.add_argument("out", nargs="?", help="verdicts TSV to write")
    ap.add_argument("-j", type=int, default=4, help="parallel tests (default 4)")
    ap.add_argument("-t", type=float, default=phpt.DEFAULT_TIMEOUT,
                    help="per-test timeout seconds (default %(default)s)")
    ap.add_argument("--table", metavar="TSV", help="aggregate an existing TSV")
    ap.add_argument("--dir", help="with --table: print only this suite key")
    a = ap.parse_args(argv)
    if a.table:
        table(a.table, a.dir)
        return 0
    if not (a.root and a.out):
        ap.error("give ROOT and OUT, or --table TSV")
    run(a.root, a.out, a.j, a.t)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
