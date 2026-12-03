# Working on php-rs

See [README.md](README.md) for build commands and [CLAUDE.md](CLAUDE.md)
for architecture and generated-source maintenance.

## Compatibility and branding

- Match PHP's observable behavior, including return values, errors, side
  effects, and evaluation order. Exact output comparisons help diagnose
  differences. Product banners, build metadata, and diagnostic wording can
  differ when the behavior is equivalent.
- Use **php-rs** as the product identity in version banners, runtime
  information, and project documentation. Use PHP and Zend names for
  compatibility references, existing PHP API identifiers, and upstream
  attribution.

## Compatibility workflow

- Compare merged stdout/stderr and exit status against PHP 8.5.14-dev
  (`php-src` commit `50207d1f5ad`), invoked with `-n`. Check Zend's source for
  visible details such as warnings, evaluation order and reflection output.
- Build `target/release/php-rs` before running a differential suite.
  `tests/run.sh` and `scripts/phpt.py` default to
  `target/php-reference-8.5.14-dev/sapi/cli/php`; set `REF_PHP` explicitly
  to use another reference. For tests that inspect build metadata, use the
  reference-identity build described in
  [the compatibility guide](docs/php-8.5.14-upgrade.md).
- Run `cargo fmt --all --check`, build release with zero warnings, run the
  applicable Rust and differential tests, and rebase onto `master` before
  starting and reporting. If the rebase changes the source, repeat the affected
  checks. Confirm the relevant behavior with a small direct comparison.
- Add a focused case under `tests/cases/<area>/` when fixing PHP behavior. For
  php-src language regressions, put the extracted case in
  `tests/cases/php_src_lang/` and run the original PHPT too.
- Use a unique temporary directory for manual probes. Run one heavy build or
  suite at a time. Run FPM, database tests with shared fixtures, and
  `tests/security` serially.

| Tool | Use |
|---|---|
| `tests/run.sh` | Run the repo's PHP cases. A `// requires: extension` comment skips a case if the reference lacks the extension. |
| `python3 -I scripts/phpt.py -j 4 -v PATH...` | Compare upstream PHPTs, including supported extension checks, setup and cleanup. `--self-test` checks the runner. |
| `scripts/phpt_suites.py` | Record all PHPT verdicts in a TSV and aggregate by suite with `--table`. |
| `scripts/diff_lexer.py`, `scripts/diff_parser.py` | Compare tokenization and parser acceptance. |

The PHPT runner locks each source test, reruns fixture setup for php-rs after
the reference cleanup, and cleans up timed-out children. It reports `stale`
when the two outputs differ and the reference also disagrees with the PHPT
expectation. Timeouts fail. Review differences for their effect on program
behavior. Compare suite counts from the same runner, reference and configuration.

## Known differential limits

- The comparison targets `php -n`. OPcache-only behavior and extensions absent
  from the reference are outside the default parity target.
- Independent process IDs, ephemeral ports, clocks, inode numbers and random
  values can differ. Confirm the first differing field and repeat flaky cases
  alone before treating them as regressions. `iso8859_encodings.phpt` needs
  more than five seconds.
- Zend and php-rs use different heap layouts. Exact allocation byte counts and
  allocation-sensitive OOM thresholds or locations are outside the differential
  target. Keep the underlying behavior tests enabled.
- FPM uses worker threads and can differ on cases requiring fork isolation.
  Run the upstream FPM suite with `-j 1` and make both binaries available to
  php-src's test harness.
- The [Linux container](docs/linux-testing.md) includes link shims for
  selected native dependencies. Use it for the Linux paths it can exercise.

Reuse the standard library, existing dependencies and project helpers. Prefer
safe Rust where it matches the reference. Edit the generator for generated
files, including constant tables and `mb_tables.rs`, then regenerate.
