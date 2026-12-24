#!/usr/bin/env python3
"""Small correctness gate for generator vm-profile counters (not a benchmark)."""
from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PROFILE = re.compile(r"^\[php-rs vm\] (.*)$", re.M)
TIMED = re.compile(r"(?P<prefix>.*?)(?:\s+)(?:[0-9]+(?:\.[0-9]+)?)$", re.M)


def run(binary: Path, script: Path, args: list[str], profile: bool = False, extra_env: dict[str, str] | None = None) -> tuple[int, str, str]:
    env = os.environ.copy()
    if profile:
        env["PHPRS_VM_PROFILE"] = "1"
    if extra_env:
        env.update(extra_env)
    cmd = [str(binary), "-n", str(script), *args]
    p = subprocess.run(cmd, text=True, capture_output=True, env=env, timeout=120)
    return p.returncode, p.stdout, p.stderr


def counters(stderr: str) -> dict[str, int]:
    rows = PROFILE.findall(stderr)
    if len(rows) != 1:
        raise AssertionError(f"expected exactly one vm profile row, got {len(rows)}")
    # Profiling is a correctness probe: diagnostics must not be silently
    # hidden by the profile parser.  Keep this strict so a warning/error cannot
    # make an otherwise matching workload look successful.
    profile_line = f"[php-rs vm] {rows[0]}"
    assert stderr.strip() == profile_line, f"unexpected profiler stderr: {stderr!r}"
    out = {}
    for item in rows[0].split():
        key, sep, value = item.partition("=")
        if not sep or not value.isdigit():
            raise AssertionError(f"malformed profile field: {item!r}")
        out[key] = int(value)
    return out


def payload(stdout: str) -> str:
    lines = [line.strip() for line in stdout.splitlines() if line.strip()]
    if len(lines) != 1:
        raise AssertionError(f"expected one result line, got {len(lines)}")
    # Last field is timing; all preceding fields are the observable result.
    fields = lines[0].split()
    if len(fields) < 2:
        raise AssertionError("short result line")
    return " ".join(fields[:-1])


def check(c: dict[str, int]) -> None:
    required = {
        "parked_hits", "parked_misses", "parked_intervening", "parked_disabled",
        "generator_parent_edges", "generator_parents_lifted", "trace_requests",
        "parked_invalid_leaf", "parked_missing_chain", "parked_invalid_root",
        "parked_unavailable", "parked_absent", "parked_publications",
        "generator_yields", "generator_resumes", "generator_full_resumes",
        "guarded_declared_append_attempts", "guarded_declared_append_hits",
        "guarded_declared_append_misses",
    }
    missing = sorted(required.difference(c))
    assert not missing, f"missing profile counters: {', '.join(missing)}"
    for key, value in c.items():
        assert value >= 0, key
    assert c["generator_parents_lifted"] <= c["generator_parent_edges"] + c["generator_full_resumes"]
    if "generator_parents_lifted_inline" in c:
        assert c["generator_parents_lifted_inline"] <= c["generator_parents_lifted"]
    if "generator_direct_resumes" in c:
        assert c["generator_direct_resumes"] <= c["generator_full_resumes"]
        assert c["generator_observer_frames"] + c["generator_parents_lifted_inline"] <= c["generator_parents_lifted"]
    miss_reasons = sum(c[key] for key in (
        "parked_disabled", "parked_intervening", "parked_invalid_leaf", "parked_missing_chain",
        "parked_invalid_root", "parked_unavailable", "parked_absent",
    ))
    assert miss_reasons == c["parked_misses"], (miss_reasons, c["parked_misses"])
    assert c["parked_publications"] <= c["generator_yields"]
    if "parked_prefix_entries" in c:
        assert c["parked_prefix_yields"] <= c["parked_prefix_entries"]
    assert c["guarded_declared_append_hits"] + c["guarded_declared_append_misses"] == c["guarded_declared_append_attempts"]


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--php-rs", type=Path, default=Path(os.environ.get("PHP_RS", ROOT / "target/debug/php-rs")))
    ap.add_argument("--ref-php", type=Path, default=Path(os.environ.get("REF_PHP", ROOT / "target/php-reference-8.5.14-dev/sapi/cli/php")))
    ap.add_argument("--depth", type=int, default=8)
    ap.add_argument("--count", type=int, default=64)
    ap.add_argument("--iterations", type=int, default=8)
    ap.add_argument("--corpora", type=Path, default=Path(os.environ["PHPRS_CORPORA"]) if os.environ.get("PHPRS_CORPORA") else None)
    ap.add_argument("--json", type=Path, default=None, help="write raw case outputs and counters")
    args = ap.parse_args()
    if args.depth < 0 or args.count < 1 or args.count % 8 or args.iterations < 1:
        ap.error("depth must be nonnegative, count a positive multiple of eight, iterations positive")
    if not args.php_rs.is_file() or not args.ref_php.is_file():
        print("profile binary or pinned reference missing", file=sys.stderr)
        return 2
    cases = [
        (ROOT / "tests/bench/generator_placement.php", [str(args.depth), str(args.count), "before", "none"]),
        (ROOT / "tests/bench/generator_placement.php", [str(args.depth), str(args.count), "after", "none"]),
        (ROOT / "tests/bench/generator_placement.php", [str(args.depth), str(args.count), "before", "mul-first"]),
        (ROOT / "tests/bench/generator_placement.php", [str(args.depth), str(args.count), "before", "mul-second"]),
        (ROOT / "tests/bench/generator_swapped_calls.php", [str(args.depth), str(args.count), "read"]),
        (ROOT / "tests/bench/generator_swapped_calls.php", [str(args.depth), str(args.count), "swap"]),
    ]
    # Keep depth fixed while increasing the number of calls in the leaf.
    for size in (8, 512):
        cases.append((ROOT / "tests/bench/generator_placement.php",
                      [str(args.depth), str(size), "before", "call-second"]))
    records: list[dict[str, object]] = []
    for script, argv in cases:
        ref_rc, ref_out, ref_err = run(args.ref_php, script, argv)
        rs_rc, rs_out, rs_err = run(args.php_rs, script, argv, True)
        assert ref_rc == rs_rc == 0 and not ref_err, (script.name, ref_rc, rs_rc, ref_err, rs_err)
        assert payload(ref_out) == payload(rs_out), (script.name, ref_out, rs_out)
        profile = counters(rs_err)
        check(profile)
        record = {"script": str(script.relative_to(ROOT)), "args": argv,
                  "payload": payload(rs_out), "counters": profile}
        records.append(record)
        print(f"ok {script.name} {' '.join(argv)} counters=" +
              " ".join(f"{k}={v}" for k, v in sorted(profile.items())))
    # Old builds dropped the chain on every unrelated next(). New builds
    # must keep the same hits as the read-only control and avoid cold walks.
    swapped = [r for r in records if r["script"].endswith("generator_swapped_calls.php")]
    read = next(r for r in swapped if r["args"][-1] == "read")
    swap = next(r for r in swapped if r["args"][-1] == "swap")
    if "lazy_resumes" in swap["counters"]:
        assert read["counters"]["parked_hits"] == swap["counters"]["parked_hits"]
        assert swap["counters"]["parked_missing_chain"] == 0
        assert swap["counters"]["parked_hits"] >= args.count - 1
    else:
        assert read["counters"]["parked_hits"] != swap["counters"]["parked_hits"], "read/swap profile signal disappeared"
    placement = [r for r in records if r["script"].endswith("generator_placement.php")]
    calls = [r for r in placement if r["args"][-1] == "call-second"]
    if "generator_direct_resumes" in calls[0]["counters"]:
        for record in calls:
            stats = record["counters"]
            count = int(record["args"][1])
            expected = count // 8 + 1 if args.depth else 0
            assert stats["generator_direct_resumes"] == expected, (record["args"], stats)
            assert stats["generator_observer_frames"] == 0, stats
            assert stats["generator_parents_lifted"] == max(0, 2 * args.depth - 1), stats
    mul_first = next(r for r in placement if r["args"][-1] == "mul-first")
    mul_second = next(r for r in placement if r["args"][-1] == "mul-second")
    if "parked_other_numeric" in mul_second["counters"]:
        assert mul_second["counters"]["parked_other_numeric"] == args.count // 8
        assert mul_first["counters"]["parked_hits"] == mul_second["counters"]["parked_hits"]
    else:
        assert mul_first["counters"]["parked_hits"] != mul_second["counters"]["parked_hits"], "mul placement profile signal disappeared"
    if "parked_prefix_yields" in mul_second["counters"]:
        # The integer loop handles all yields after the first in place,
        # including the multiply at the beginning of each subsequent group.
        for record in placement:
            if record["args"][-1] == "call-second":
                continue
            stats = record["counters"]
            assert stats["parked_hits"] == args.count - 1, (record["args"], stats)
            assert stats["parked_prefix_yields"] == 0, (record["args"], stats)
        assert mul_first["counters"]["parked_other_numeric"] == 0

    def check_fixture(name: str) -> dict[str, int]:
        script = ROOT / "tests/cases/generators" / name
        ref_rc, ref_out, ref_err = run(args.ref_php, script, [])
        rs_rc, rs_out, rs_err = run(args.php_rs, script, [], True)
        assert ref_rc == rs_rc == 0 and not ref_err and ref_out == rs_out
        profile = counters(rs_err)
        check(profile)
        records.append({"script": str(script.relative_to(ROOT)), "args": [],
                        "payload": rs_out, "counters": profile})
        return profile

    if "parked_prefix_entries" in mul_second["counters"]:
        # The two increments before string yields need the scalar prefix.
        # Neither the intervening call nor the final return should enter it.
        profile = check_fixture("parked_prefix_barrier.php")
        assert profile["parked_prefix_entries"] == profile["parked_prefix_yields"] == 2, profile
        if "generator_direct_resumes" in profile:
            # The call and return enter the leaf directly. Only the trace
            # observes the two relays between initial entry and promotion.
            assert profile["generator_direct_resumes"] == 2, profile
            assert profile["generator_observer_frames"] == 2, profile
            assert profile["generator_parents_lifted"] == 6, profile
            assert profile["generator_parents_lifted_inline"] == 1, profile
            assert check_fixture("delegated_frame_restore.php")["generator_direct_resumes"] == 0
            assert check_fixture("logical_delegation.php")["generator_observer_frames"] > 0
            assert check_fixture("reentrant_delegate_trace.php")["generator_observer_frames"] == 2
        elif "generator_parents_lifted_inline" in profile:
            # Both relays first enter cold. On the call and final return
            # their frames fit in the stack space used on initial entry.
            assert profile["generator_parents_lifted"] == 6, profile
            assert profile["generator_parents_lifted_inline"] == 4, profile
            check_fixture("delegated_frame_restore.php")
    profile = check_fixture("lazy_caller_chain.php")
    assert profile["trace_requests"] == 3
    if "lazy_resumes" in profile:
        assert profile["lazy_resumes"] == 6
    twig = ROOT / "tests/bench/frameworks/twig3_render.php"
    if args.corpora and (args.corpora / "composer-demo/vendor/autoload.php").is_file():
        extra = {"PHPRS_CORPORA": str(args.corpora), "PHPRS_BENCH_WARM": "0"}
        ref_rc, ref_out, ref_err = run(args.ref_php, twig, [str(args.iterations)], extra_env=extra)
        rs_rc, rs_out, rs_err = run(args.php_rs, twig, [str(args.iterations)], True, extra)
        assert ref_rc == rs_rc == 0, (ref_err, rs_err)
        ref_row, rs_row = json.loads(ref_out), json.loads(rs_out)
        assert ref_row["check"] == rs_row["check"], (ref_row, rs_row)
        profile = counters(rs_err)
        check(profile)
        records.append({"script": str(twig.relative_to(ROOT)), "args": [str(args.iterations)],
                        "reference": ref_row, "result": rs_row, "counters": profile})
        print("ok twig3_render.php counters=" +
              " ".join(f"{k}={v}" for k, v in sorted(profile.items())))
    else:
        print("skip twig3_render.php (set PHPRS_CORPORA to a Twig corpus)")
    if args.json:
        args.json.write_text(json.dumps(records, indent=2, sort_keys=True) + "\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
