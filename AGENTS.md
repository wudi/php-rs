# Working on php-rs

Practical notes for AI agents. `CLAUDE.md` has the architecture; this has the
workflow, the scripts worth reusing, and the traps that have already cost us
time. Read this before starting a task.

## Ground rules

- **Success = byte-identical output to `/opt/homebrew/bin/php -n`**, merged
  stdout+stderr, including exit code. Not "close enough", not "the test's
  `--EXPECT--`".
- The reference is authoritative over the test file. Many php-src tests carry
  stale or nondeterministic expectations — see "Stale expectations" below.
- Build `target/release/php-rs` before any differential run. `tests/run.sh`
  does not build.
- `cargo fmt --all --check` must stay clean; `git rebase master` before you
  start, and again before you report.

## Scripts that exist — use them, don't rewrite them

| script | what it does |
|---|---|
| `tests/run.sh` | every `tests/cases/**/*.php` through php-rs and `$REF_PHP -n`; merged output must match. `REF_PHP=/opt/homebrew/bin/php tests/run.sh` |
| `tests/run_phpt.sh` | a PHPT directory under the same differential rule; `--INI--` forwarded as `-d` |
| `scripts/diff_phpt.py` | parallel PHPT runner. `-j N`, `-v`, `-o failures.txt`. Honors `--SKIPIF--` via the reference and copies fixture dirs. **Prefer this over a hand-rolled bash loop.** |
| `scripts/diff_lexer.py`, `scripts/diff_parser.py` | lexer/parser differential runs |
| `scripts/gen_mbstring_tables.php` | regenerates `mb_tables.rs` from php-src; must reproduce byte-identically |
| `scripts/dump_tokens.php` | reference token dump for lexer work |

`scripts/diff_phpt.py` is the one to reach for. The ad-hoc bash runners agents
keep writing are slower, single-threaded, and (see next section) unsafe to run
in parallel.

### Running two agents at once

Ad-hoc runners that write fixed paths (`/tmp/d_actual.txt`, `/tmp/d_ref.txt`)
**corrupt each other**: two concurrent runs overwrite the same files and you get
invented counts (one run reported "92 passed / 313 failed" on a suite that was
actually ~400 passing). If you must copy a runner, `sed` every temp path to
include your own agent id. Better: use `scripts/diff_phpt.py`, which uses
per-test temp dirs.

Counts from different runners are **not comparable**. `diff_phpt.py`, the old
bash runners, and php-src's own `run-tests.php` disagree because they treat
`--SKIPIF--` and section support differently. Always compare before/after with
the *same* harness, or re-measure the baseline yourself.

## Traps that have already burned us

**A branch based on a stale commit.** Every single worktree agent so far has
started from an old base. Before starting: `git log --oneline -1` vs
`git log --oneline -1 master`. A "rebase" that shows thousands of deletions
means you are merging an ancient tree — abort and rebase, never resolve that by
hand.

**Hand-resolving a semantic conflict.** Two branches rewrote the same mbstring
INI handlers in incompatible shapes; the hand resolution silently dropped a
security fix (GHSA-74r9). If both sides changed the same *logic*, pick one
shape and re-apply the other side's work on top, or send it back to the agent
that wrote it.

**Trusting a reported test count.** Re-measure on master after merging. Agents
have reported "67 passed" for a suite that measures 63 on the same tree.

**Assuming the bottleneck is where the profile points.** A "frameless builtins"
effort cut 23% off builtin calls — real, but the actual gap is that the
interpreter is ~20× slow on *every* opcode, including an empty loop. Micro-
optimizing the call path cannot close that. Measure an empty loop first.

**Guessing at Zend.** For anything user-visible (warning text, error class,
evaluation order, `var_dump` shape) read `zend_*.c` / the relevant
`ext/*/*.c`. Where the stub says `@tentative-return-type`, a signature mismatch
is a `Deprecated:`, not a `Fatal error:` — this is easy to get backwards.

**`@cvalue ... = UNKNOWN` in stubs.** Class constants declared this way are not
resolved; using one raises `Undefined constant "UNKNOWN"`. If you need such a
constant, the fix belongs in the generator, not in a hand-written table.

**Generated files.** `crates/php-engine/src/builtins/mb_tables.rs` is generated
by `scripts/gen_mbstring_tables.php` and must never be hand-edited — edit the
script and regenerate. Regeneration must be byte-identical. Any new generated
table should follow the same pattern and be documented in `CLAUDE.md`.

## Stale or nondeterministic tests

Acceptance is "our output == reference output", so a test whose `--EXPECT--`
does not match what the reference prints is **not our bug**. Known cases:

- `gh23106.phpt` — the reference returns uninitialized memory; the values vary
  run to run. Untouchable, always skipped.
- `iso8859_encodings.phpt` — takes ~25 s; a 5 s per-test timeout reports it as a
  failure. Use a 60 s timeout before believing it.
- `tests/cases/exec/proc_open.php` — pre-existing intermittent flake, unrelated
  to any change. Re-run before investigating.

Check a suspicious failure by running the reference by hand:

```bash
cd /tmp && php -n <(sed -n '/^--FILE--$/,/^--[A-Z]*--$/p' the.phpt) 2>&1 | diff - <(sed -n '/^--EXPECT--$/,$p' the.phpt)
```

## Adding behavior

- One focused differential case per behavior under `tests/cases/<area>/`. No
  expected-output files are stored — the reference is the expectation.
- For php-src regressions, keep the extracted case under
  `tests/cases/php_src_lang/` and also run the original `.phpt`.
- Verify against `php -n` by hand *as well as* through a suite: the suites are
  small and pass while edge cases are still wrong. Every merged branch this
  session had at least one behavior the suite did not cover and that manual
  probing caught.

## Reuse before writing

Standard instruction for this repo: prefer an existing crate or the standard
library over hand-rolling (crypto, base64, hashing, time zones, MIME). The
DateTime work vendored php's own `timelib` rather than reimplementing date
parsing — that is the right instinct for anything with a large format surface.
Where a crate cannot match the reference byte for byte, say so with evidence
rather than silently diverging.
