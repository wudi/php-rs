#!/usr/bin/env python3
"""Record one isolated CLI process with its own versioned JIT map and raw PCs."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE))
from report import CodeIndex
import frameworks


def split_maps(stderr):
    maps, diagnostics = [], []
    for line in stderr.splitlines(keepends=True):
        if line.startswith("PHPRS_JIT_MAP "):
            maps.append(json.loads(line.removeprefix("PHPRS_JIT_MAP ")))
        else:
            diagnostics.append(line)
    return maps, "".join(diagnostics)


def mac_samples(stream, binary, pid):
    header = stream.readline().split()
    if len(header) != 5 or int(header[0]) != pid:
        raise ValueError("missing CPU sampler data, rebuild with engine_profile/build.sh")
    base = int(header[1], 16)
    n, cycles, instructions = map(int, header[2:])
    samples, native, offsets = [], {}, {}
    for row in stream:
        raw, image, path, symbol = row.rstrip("\n").split("\t", 3)
        pc = int(raw, 16)
        samples.append([pc, 1])
        if int(image, 16) == base:
            offsets[pc] = pc - base
        elif path:
            native[pc] = [[symbol or "?", path, 0]]
    if n != len(samples) or not base:
        raise ValueError("CPU sample buffer overflow or truncated capture")
    frames = json.loads(subprocess.check_output(
        ["/usr/bin/python3", "-I", HERE / "symbols.py", binary],
        text=True, input=json.dumps(list(offsets.values()))))
    native.update(zip(offsets, frames, strict=True))
    return dict(unit="cpu_ticks", pid=pid, load_address=base, cycles=cycles,
                instructions=instructions, samples=samples, native=native)


def perf_samples(text):
    # One cycles:u event and no call graph. Preserve the period of every sample.
    samples, native, pids = [], {}, set()
    for line in text.splitlines():
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        row = re.fullmatch(r"\s*(\d+):?\s+(\d+)\s+([0-9a-fA-F]+)\s+(.+?)\s+\((.*)\)\s*", line)
        if not row:
            raise ValueError(f"unrecognized or lost perf event: {line[:200]}")
        pid, period, ip, name, image = row.groups()
        if int(period) <= 0:
            raise ValueError("invalid perf period")
        pids.add(int(pid))
        pc = int(ip, 16)
        samples.append([pc, int(period)])
        if image != "[unknown]":
            native[pc] = [[name, image, 0]]
    if len(pids) != 1:
        raise ValueError("need perf samples from exactly one process")
    return dict(unit="user_cycle_period", pid=pids.pop(), samples=samples, native=native)


def collect(command, env):
    with tempfile.TemporaryDirectory() as tmp:
        data = Path(tmp) / "perf.data"
        with tempfile.TemporaryFile(mode="w+t") as stream:
            if sys.platform == "darwin":
                env["PHPRS_CPU_FD"] = str(stream.fileno())
                prefix, fds = [], (stream.fileno(),)
            elif sys.platform.startswith("linux"):
                prefix = ["perf", "record", "-q", "-e", "cycles:u", "-c", "2000003",
                          "-o", str(data), "--"]
                fds = ()
            else:
                raise RuntimeError("unsupported CPU sampler")
            with subprocess.Popen(prefix + command, env=env, text=True, pass_fds=fds,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
                stdout, stderr = child.communicate()
            maps, errors = split_maps(stderr)
            if errors or child.returncode:
                raise RuntimeError(f"profiling process exited {child.returncode}: {errors[-2000:]}")
            if prefix:
                output = subprocess.run(
                    ["perf", "script", "-i", data, "--show-lost-events", "-F",
                     "pid,period,ip,sym,dso"], capture_output=True, text=True, check=True)
                if output.stderr:
                    raise RuntimeError(output.stderr)
                profile = perf_samples(output.stdout)
            else:
                stream.seek(0)
                profile = mac_samples(stream, command[0], child.pid)
    if not profile["samples"]:
        raise ValueError("no samples, increase workload iterations")
    CodeIndex(maps, profile["pid"])
    profile["maps"] = maps
    return stdout, profile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("workload", choices=sorted(p.stem for p in Path(frameworks.DIR).glob("*.php")))
    parser.add_argument("--iterations", required=True, type=int)
    parser.add_argument("--binary", type=Path, default=Path("target/dist/php-rs"))
    parser.add_argument("--jit-off", action="store_true")
    parser.add_argument("-o", "--output", type=Path, required=True)
    args = parser.parse_args()
    if args.iterations < 1 or args.output.exists():
        parser.error("use a positive iteration count and a new output path")
    frameworks.PHP_RS = str(args.binary.resolve())
    commands = frameworks.interpreter_commands()
    for cmd in commands.values():
        cmd.extend([str(Path(frameworks.DIR) / (args.workload + ".php")), str(args.iterations)])
    _, expected = frameworks.run_once(commands["php"])
    command = commands["php-rs"]
    env = dict(os.environ, PHPRS_JIT_MAP="1", PHPRS_CORPORA=frameworks.CORPORA,
               PHPRS_JIT="0" if args.jit_off else "1")
    stdout, profile = collect(command, env)
    ms, check = frameworks.parse_result(command, 0, stdout, "")
    if check != expected:
        raise RuntimeError(f"reference mismatch: {check!r} != {expected!r}")
    if args.jit_off and profile["maps"]:
        raise RuntimeError("unexpected JIT code with PHPRS_JIT=0")
    if not args.jit_off and not profile["maps"]:
        raise RuntimeError("no JIT maps, verify the build or increase iterations")
    # Save source anchors from the same checkout as the build. Only charge
    # the actual opcode reads and switches, never the whole handler body.
    execute = Path(frameworks.ROOT) / "crates/php-engine/src/vm/execute.rs"
    profile["dispatch_lines"] = [
        n for n, line in enumerate(execute.read_text().splitlines(), 1)
        if line.strip() in ("let op = &ops[ip];", "let op = cursor.op;", "match op.code {")
    ]
    profile.update(version=1, workload=args.workload, check=check, ms=ms, commands=commands,
                   iterations=args.iterations, warm=os.getenv("PHPRS_BENCH_WARM") == "1",
                   sampler="ITIMER_PROF" if sys.platform == "darwin" else "perf cycles:u",
                   platform=platform.platform(), jit=not args.jit_off,
                   sha256=hashlib.sha256(args.binary.read_bytes()).hexdigest())
    with args.output.open("x") as f:
        json.dump(profile, f, separators=(",", ":"))
    print(args.workload, len(profile["samples"]), profile["unit"], len(profile["maps"]),
          "code bodies, reference matched")


if __name__ == "__main__":
    main()
