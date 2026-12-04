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

## Ev scenarios

Build the Unix CLI with the optional built-in Ev module:

    cargo build --release --features ext-ev --bin php-rs

Set `REF_PHP` to the pinned PHP reference with PECL Ev 1.3.1 loaded even
under `-n`. A wrapper that adds `-d extension=/absolute/path/to/ev.so` also works.

    REF_PHP=/path/to/php-with-ev python3 -I scripts/phpt.py -v -j 1 tests/cases/ev

Pass the unpacked PECL package's `tests` directory to the same runner to include
its upstream cases. Both `05_timer.phpt` and `09_loop_timer.phpt` print absolute
clock values. Compare their numbered assertions. `09_loop_timer.phpt` can also
print callbacks in a different order between runs of the same interpreter.

Revolt Event Loop v1.1.0 exercises Ev under a Fiber scheduler. From a Revolt
checkout with its development dependencies installed, run the Ev driver suite
with `REF_PHP` and `PHP_RS` set to the absolute paths of the two CLIs.

    "$REF_PHP" -n -d zend.assertions=1 -d assert.exception=1 vendor/bin/phpunit test/Driver/EvDriverTest.php
    "$PHP_RS" -n -d zend.assertions=1 -d assert.exception=1 vendor/bin/phpunit test/Driver/EvDriverTest.php

The loop ownership scenarios exercise default-loop identity across reconstruction
and the detached watcher state during teardown. With a live non-default loop,
PECL Ev 1.3.1 still resolves `getLoop()` from a temporary constructor value, so
its result can vary. php-rs returns the owning `EvLoop` for that case, as
documented in the [PHP manual](https://www.php.net/manual/en/evwatcher.getloop.php).

The data cleanup cases cover both an object stored directly in `data` and
nested arrays whose elements read `data` from their destructors while the
retiring array is destroyed in bucket order. Already-freed earlier elements
are omitted from the releasing view rather than exposing dangling pointers.

A truthy, invalid return from a user wrapper's `stream_cast()` can terminate
the Linux PECL process during descriptor probing. php-rs raises the
`TypeError` observed with the Darwin reference. The actual cast and retry
scenario is differential-tested on both platforms.
