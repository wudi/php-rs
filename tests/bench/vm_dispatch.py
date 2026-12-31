#!/usr/bin/env python3
"""Count interpreter dispatch stages independently of release timings.

Set PHP_RS to a php-cli build with php-engine/vm-profile. Measure one and
two passes in separate processes to estimate the work of the second pass.
Dispatch and method counts cover run_ops only. Retirement counts cover
pop_or_recycle_frame_used independently of the dispatch loop.
"""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from rust_fixtures import exported
from frameworks import CORPORA, DIR, fingerprints, interpreter_commands, parse_result, run_once
from generator_profile_check import counters

ROW = re.compile(r"\[php-rs dispatch\] (\w+) inner=(\d+) outer=(\d+) general=(\d+)")
STAGES = ("inner", "outer", "general")


def validate_calls(rows, events):
    # Unlike an arbitrary opcode, InitMethodCall reaches exactly one of
    # these four exits from the outer match. Check processes, not deltas.
    methods = rows.get("InitMethodCall", {})
    frames = events["method_frames"]
    direct = frames + events["method_frameless"]
    pending = events["method_pending"]
    attempts = events["method_adjacent"]
    outer = methods.get("outer", 0)
    general = methods.get("general", 0)
    if direct + pending + general != outer or not direct <= attempts <= outer - pending:
        raise RuntimeError(f"inconsistent method paths: {outer=} {general=} {pending=} {direct=} {attempts=}")
    if (events["method_implicit"] + events["method_temporary"] > frames
            or events["method_zero_args"] + events["method_typed_entry"] > frames
            or events["method_same_scope"] > frames
            or events["method_implicit_zero_same"] > min(events["method_zero_args"],
                                                         events["method_implicit"],
                                                         events["method_same_scope"])):
        raise RuntimeError("inconsistent direct method frame counts")
    retired = events["retired_frames"]
    if (max(events["retired_stack"], events["retired_cold"], events["retired_owner_frames"]) > retired
            or events["retired_owner_frames"] > events["retired_owners"]
            or events["retired_tail_undef"] > events["retired_undef"]
            or events["retired_temps"] > events["retired_slots"]
            or events["retired_undef_temps"] > min(events["retired_temps"], events["retired_undef"])
            or events["retired_undef"] + events["retired_owners"] > events["retired_slots"]):
        raise RuntimeError("inconsistent retirement counts")


def collect(command):
    env = dict(os.environ, PHPRS_CORPORA=CORPORA, PHPRS_VM_PROFILE="1", PHPRS_VM_DISPATCH="1")
    child = subprocess.run(command, env=env, text=True, capture_output=True, timeout=180)
    rows = {}
    other = []
    for line in child.stderr.splitlines():
        match = ROW.fullmatch(line)
        if not match:
            other.append(line)
            continue
        opcode, *values = match.groups()
        if opcode in rows:
            raise RuntimeError(f"duplicate dispatch row for {opcode}")
        rows[opcode] = dict(zip(STAGES, map(int, values)))
    if not rows:
        raise RuntimeError(f"missing dispatch profile from {command[0]}: {child.stderr[:500]}")
    events = counters("\n".join(other))
    validate_calls(rows, events)
    return child, {"opcodes": rows, "events": events}


def profile(command, expected):
    child, result = collect(command)
    _, check = parse_result(command, child.returncode, child.stdout, "")
    if check != expected:
        raise RuntimeError(f"{command[-1]} produced {check!r}, expected {expected!r}")
    return result


def self_test(commands):
    # Exercise implicit, temporary and inherited receivers. The last add
    # has an intervening expression, so INIT has to save a pending call.
    script = """
        class Counter {
            public int $value = 1;
            function read(): int { return $this->value; }
            function twice(): int { return $this->value * 2; }
            function add(int $delta): int { return $this->value + $delta; }
            function step(): int {
                $x = $this->twice();
                return $this->read() + $this->add($x) + $this->add($x + 1);
            }
        }
        class Derived extends Counter {}
        function probe($obj) {
            $sum = 0;
            for ($i = 0; $i < 7; $i++) {
                $sum += $obj->step() + (new Counter)->twice();
            }
            return $sum;
        }
        echo probe(new Counter), " ", probe(new Derived);
    """
    ref = subprocess.run([*commands["php"], "-r", script], capture_output=True, text=True, check=True)
    child, result = collect([*commands["php-rs"], "-r", script])
    if ref.stderr or child.returncode or child.stdout != ref.stdout or ref.stdout != "70 70":
        raise RuntimeError(f"method profile probe failed: {ref.stdout!r} {ref.stderr!r} {child.stdout!r}")
    events = result["events"]
    required = ("method_pending", "method_frameless", "method_implicit_zero_same",
                "method_temporary", "method_typed_entry", "retired_owners", "retired_undef_temps")
    missing = [key for key in required if not events[key]]
    if missing or events["method_frames"] == events["method_same_scope"]:
        raise RuntimeError(f"missing profile paths: {missing}, check inherited calls")
    with exported("crates/php-engine/src/compat/shared.rs") as directory:
        case = str(directory / "oop/empty_property_return.php")
        ref = subprocess.run([*commands["php"], case], capture_output=True, text=True, check=True)
        child, result = collect([*commands["php-rs"], case])
    if ref.stderr or child.returncode or child.stdout != ref.stdout:
        raise RuntimeError("empty property guard changed output or exit status")
    # Both flush and reversed have three empty-array hits after warming.
    # Countable, references, property hooks and namespace calls must fall back.
    hits = result["events"]["empty_property_returns"]
    # Both methods resume once, and consume resumes twice after its cold call.
    resumes = result["events"]["nonempty_property_resumes"]
    if (hits, resumes) != (6, 4):
        raise RuntimeError(f"expected six empty returns and four nonempty resumes, got {hits}, {resumes}")
    print("Method dispatch and retirement counters passed")


def difference(first, both):
    # A handler can consume other instructions or change IP before reaching
    # a later stage. Do not subtract one dispatch stage from another.
    return {
        "events": {key: value - first["events"][key] for key, value in both["events"].items()},
        "opcodes": {
            op: {stage: both["opcodes"].get(op, {}).get(stage, 0)
                 - first["opcodes"].get(op, {}).get(stage, 0) for stage in STAGES}
            for op in sorted(first["opcodes"].keys() | both["opcodes"].keys())
        },
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--json", type=Path, help="save both profiles, deltas and checksums")
    parser.add_argument("--calls", action="store_true", help="show method paths and frame retirement")
    parser.add_argument("--self-test", action="store_true", help="check counters without framework corpora")
    args = parser.parse_args()
    commands = interpreter_commands()
    if args.self_test:
        self_test(commands)
        return
    hashes = fingerprints(commands)
    results = {}
    if args.calls:
        print(f"{'workload':28} {'direct':>9} {'no frame':>9} {'pending':>9} {'general':>9} "
              f"{'retired':>9} {'slots':>10} {'tail undef':>10}")
    else:
        print(f"{'workload':28} {'inner':>10} {'outer':>10} {'general':>10} {'frames':>9}  top general entries")
    for path in sorted(Path(DIR).glob("*.php")):
        profiles = []
        for warm in ("0", "1"):
            os.environ["PHPRS_BENCH_WARM"] = warm
            _, expected = run_once([*commands["php"], str(path)])
            profiles.append(profile([*commands["php-rs"], str(path)], expected))
        delta = difference(*profiles)
        results[path.stem] = dict(check=expected, first=profiles[0], both=profiles[1], delta=delta)
        rows = delta["opcodes"]
        if args.calls:
            e = delta["events"]
            general = rows.get("InitMethodCall", {}).get("general", 0)
            print(f"{path.stem:28} {e['method_frames']:9} {e['method_frameless']:9} "
                  f"{e['method_pending']:9} {general:9} {e['retired_frames']:9} "
                  f"{e['retired_slots']:10} {e['retired_tail_undef']:10}", flush=True)
            continue
        totals = [sum(row[k] for row in rows.values()) for k in STAGES]
        top = sorted(rows, key=lambda op: rows[op]["general"], reverse=True)[:3]
        print(f"{path.stem:28}", *(f"{n:10}" for n in totals), f"{delta['events']['frames']:9} ",
              " ".join(f"{op}={rows[op]['general']}" for op in top), flush=True)
    if hashes != fingerprints(commands):
        raise RuntimeError("interpreter changed during profiling")
    if args.json:
        args.json.write_text(json.dumps(dict(commands=commands, binaries_sha256=hashes,
                                             corpora=CORPORA, workloads=results), indent=2) + "\n")


if __name__ == "__main__":
    main()
