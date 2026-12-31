#!/usr/bin/env python3
"""Build a native php-rs CLI with profile-guided optimization on Unix.

Run from the repository with the pinned reference PHP, the Composer benchmark
corpus (PHPRS_CORPORA), and llvm-tools-preview for the active Rust toolchain.
Use PHP_RS=target/pgo/php-rs with scripts/phpt.py or the benchmark runners.
The default release build and its Cargo configuration remain independent.
"""
import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parent.parent
TRAINING = ("doctrine_dbal_sqlite", "nikic_php_parser", "symfony_expr_and_string", "twig3_render")

# Keep the same workspace wrapper path for both builds. Cargo incorporates
# that path into symbol names, which LLVM uses to associate profile counters.
# Restrict instrumentation to the VM and CLI. In particular, build scripts
# and dependencies must not produce training data.
WRAPPER = r'''
import os
from pathlib import Path
import sys

args = sys.argv[1:]
if "--crate-name" in args:
    name = args[args.index("--crate-name") + 1]
    if name in ("php_engine", "php_cli", "php_rs"):
        option = os.environ["PHPRS_PGO_OPTION"]
        stamp = Path(__file__).with_name(name + ".metadata")
        metadata = next(arg for arg in args if arg.startswith("metadata="))
        if option.startswith("-Cprofile-generate="):
            stamp.write_text(metadata)
        elif stamp.read_text() != metadata:
            sys.exit(f"Profile metadata mismatch for {name}")
        args.append(option)
os.execvp(args[0], args)
'''


def rustc(*args):
    return subprocess.check_output(["rustc", *args], text=True, cwd=ROOT).strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--llvm-profdata", type=Path, help="override the tool bundled with Rust")
    args = parser.parse_args()
    if os.name != "posix":
        parser.error("the compiler wrapper requires a Unix host")
    host = next(s.split()[1] for s in rustc("-vV").splitlines() if s.startswith("host: "))
    tools = Path(rustc("--print", "sysroot")) / "lib/rustlib" / host / "bin"
    profdata = (args.llvm_profdata or tools / "llvm-profdata").resolve()
    if not os.access(profdata, os.X_OK):
        parser.error(f"missing {profdata}. Install llvm-tools-preview or specify --llvm-profdata")
    destination = ROOT / "target/pgo"
    destination.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=destination) as tmp:
        work = Path(tmp)
        wrapper = work / "rustc-pgo"
        # The absolute interpreter preserves Cargo's dynamic library paths
        # for rustc and rust-objcopy on macOS.
        wrapper.write_text(f"#!{sys.executable}\n" + WRAPPER)
        wrapper.chmod(0o700)

        def build(stage, option):
            # Independent target directories prevent Cargo reusing the
            # instrumented binary when only the wrapper's option changes.
            target = work / stage
            env = dict(os.environ, RUSTC_WORKSPACE_WRAPPER=str(wrapper), PHPRS_PGO_OPTION=option)
            subprocess.run(["cargo", "build", "--release", "--locked", "-p", "php-cli",
                            "--bin", "php-rs", "--target-dir", target], env=env, cwd=ROOT, check=True)
            return target / "release/php-rs"

        raw = work / "raw"
        raw.mkdir()
        instrumented = build("instrumented", f"-Cprofile-generate={raw}")
        env = dict(os.environ, PHP_RS=str(instrumented), LLVM_PROFILE_FILE=str(raw / "%m.profraw"))
        subprocess.run([sys.executable, "-I", "-B", "tests/bench/frameworks.py",
                        "--interpreter-only", "--warm", "-r", "1", *TRAINING],
                       env=env, cwd=ROOT, check=True)
        profile = work / "engine.profdata"
        profiles = sorted(raw.glob("*.profraw"))
        if not profiles:
            sys.exit("No execution profiles produced by training")
        subprocess.run([profdata, "merge", "-o", profile, *profiles], check=True)
        optimized = build("optimized", f"-Cprofile-use={profile}")
        subprocess.run([optimized, "-n", "-v"], cwd=ROOT, check=True)
        optimized.replace(destination / "php-rs")
        print(destination / "php-rs")


if __name__ == "__main__":
    main()
