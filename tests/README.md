# Test corpus

From the repository root, build the interpreter and run the differential cases:

```sh
cargo build --release --locked
tests/run.sh
```

The runner compares merged stdout and stderr plus exit status with the
[reference PHP CLI](../docs/php-8.5.14-upgrade.md) under `-n`. Use reported
differences to diagnose behavior differences. Tests that declare
`// requires: extension` are skipped if the reference lacks that extension.

To compare upstream PHPTs, pass files or directories to the PHPT runner:

```sh
python3 -I scripts/phpt.py -v /path/to/php-src/tests/lang
```

See [the development workflow](../AGENTS.md) for verdicts and known limits.
