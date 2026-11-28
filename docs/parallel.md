# PHP parallel

Build the optional native module with `cargo build --release -p php-cli --features ext-parallel`.
The resulting binary loads the module at startup. Check it with
`target/release/php-rs -n --ri parallel`.

Each Runtime owns an interpreter and a dedicated OS thread. It runs its bootstrap
once and processes tasks in FIFO order. The functional API reuses idle runtimes.
Tasks and values transfer as owned snapshots. Channels and Sync objects carry
shared synchronization handles. Named channels are shared among runtimes created
by the same PHP request.

Cancellation and runtime termination interrupt PHP execution at VM polling
points. A call already blocked in an internal function may have to finish
before the thread can stop.

## Differential verification

The PECL extension requires a ZTS reference build. Build one from the project's
pinned php-src revision and PECL parallel 1.2.16 in an isolated directory. Put
Bison 3 or newer and re2c on `PATH` for both configure and make.

```bash
parallel_ref="$PWD/target/parallel-reference"
mkdir -p "$parallel_ref"
git -C /path/to/php-src archive 50207d1f5ad | tar -x -C "$parallel_ref"
git clone --depth 1 --branch v1.2.16 https://github.com/krakjoe/parallel.git "$parallel_ref/ext/parallel"
(
    cd "$parallel_ref"
    ./buildconf --force
    ./configure --disable-all --enable-cli --disable-cgi --disable-phpdbg --enable-zts --enable-parallel
    make -j6 sapi/cli/php
)
cargo build --release -p php-cli --features ext-parallel
REF_PHP="$parallel_ref/sapi/cli/php" python3 -I scripts/phpt.py -j 4 -t 10 "$parallel_ref/ext/parallel/tests"
```

Anonymous channel names include an instruction address. The upstream
`channel/021.phpt` and `channel/022.phpt` cases use `EXPECTF` for that address,
which also differs between separate runs of the ZTS reference.

The PHP scripts under [tests/cases/parallel](../tests/cases/parallel) exercise a
two-thread file hashing pipeline, FIFO job execution with bootstrap state,
interpreter isolation during cyclic object transfer, and Sync notification
followed by task cancellation and runtime termination. The default differential
suite skips these cases when its reference lacks parallel.

Compare the four application scenarios directly with the ZTS reference using the
same timeout and merged-output handling as the PHPT runner.

```bash
PYTHONPATH=scripts python3 - "$parallel_ref/sapi/cli/php" <<'PY'
from pathlib import Path
import os
import sys
from phpt import run

for case in sorted(Path("tests/cases/parallel").glob("*.php")):
    commands = ([sys.argv[1], "-n", str(case)], ["target/release/php-rs", "-n", str(case)])
    outputs = [run(cmd, os.getcwd(), 10) for cmd in commands]
    ref, actual = outputs
    assert ref is not None and actual is not None, f"{case}: timeout"
    assert (ref, ref.returncode) == (actual, actual.returncode), f"{case}: output or exit status differs"
    print(f"{case}: match")
PY
```
