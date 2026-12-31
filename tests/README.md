# Native regressions

Run from the repository root. None of these commands needs PHP.

```sh
cargo test --locked -p php-engine --lib compat::
cargo test --locked -p php-cli --test compat --test workers -- --test-threads=1
tests/run.sh
```

The last command runs the optimized suites, including stack limits that depend
on release frame sizes. Use a Rust filter for a single case, for example
`cargo test --locked -p php-engine --lib compat::control_flow::goto_backward`.
Feature-specific tests use Cargo features. Live services require separate,
explicit, serial runs against disposable fixtures.

## Adding a case

Write one named `#[test]` in [engine compat](../crates/php-engine/src/compat)
for each language behavior. Pass the full inline input, expected bytes and exit
status to `super::assert_php`. Capture both output streams in order from the
[pinned PHP 8.5 CLI](../docs/php-8.5.14-upgrade.md) with `-n` at development
time and verify the observation twice. Keep errors, NUL bytes and final newlines.
Use the logical path `/case.php` for the in-memory main file.

Use [CLI compat](../crates/php-cli/tests/compat) when a real process or file
descriptor matters. `Case::new` runs the Cargo-built php-rs in a private working
directory. Use `.with_script()` when file semantics matter and `.fixture()`
for related files. Only non-script assets may be included from disk.
Keep every PHP input and expected result in Rust. Do not load or embed external
PHP fixtures, generate tests in a build script, or invoke a reference CLI in
tests. See the [migration record](../docs/rust-test-migration.md).

## Optional compatibility audits

The pinned reference aborts on the inline UTF byte-matching case. Run
`cargo test --locked -p php-cli --test pcre` to check that php-rs rejects
the pattern at compilation and continues executing the script. The ordinary
`/u` modifier is covered by native regressions.

To compare upstream PHPTs, pass files or directories to the PHPT runner:

```sh
python3 -I scripts/phpt.py -v /path/to/php-src/tests/lang
```

See [the development workflow](../AGENTS.md) for verdicts and known limits.

## Opt-in extension scenarios

Each opt-in extension below has a CLI compat module of the same name, gated on
its `ext-<name>` feature: `amqp`, `apcu`, `brotli`, `decimal`, `ds`, `enchant`,
`imagick`, `lz4`, `lzf`, `maxminddb`, `snappy`, `uuid` and `zstd`. The baselines come from PHP 8.5 with the matching
extension loaded. None of these cases needs an external service.

    cargo test --locked -p php-cli --features ext-ds --test compat -- ds::

The APCu cases pass `apc.enable_cli=1` themselves. The Imagick cases need a
working ImageMagick 7 and fail in builds made with `PHPRS_IMAGICK_STUB`.

## Ev scenarios

Run the bundled Ev scenarios on Unix.

    cargo test --locked -p php-cli --features ext-ev --test compat -- ev:: --test-threads=1

For an upstream audit, use PECL Ev 1.3.1 and a reference wrapper that passes
`-d extension=/absolute/path/to/ev.so` under `-n`.

    REF_PHP=/path/to/php-with-ev python3 -I scripts/phpt.py -v -j 1 /path/to/ev-1.3.1/tests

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

## Redis scenarios

Run the offline metadata check with
`cargo test --locked -p php-cli --test compat --features ext-redis -- redis::metadata`.

Set these variables to run the corresponding scenarios against clean, isolated
fixtures.

| Environment variable | Fixture |
| --- | --- |
| `PHP_RS_REDIS_PORT` | Standalone Redis on a loopback port with database numbers 0 through 3 available |
| `PHP_RS_REDIS_SENTINEL_PORT` | Sentinel on loopback monitoring `127.0.0.1:6379` as `php-rs-redis`, quorum 1, without replicas or peer Sentinels |
| `PHP_RS_REDIS_ARRAY_HOSTS` | Comma-separated loopback host:port entries for at least two standalone nodes |
| `PHP_RS_REDIS_CLUSTER_PORT` | Loopback seed port of a cluster with three primaries and all slots assigned |
| `PHP_RS_REDIS_REPLICA_CLUSTER_PORT` | Loopback seed port of a cluster with a synced replica for every primary |
| `PHP_RS_REDIS_TLS_PORT`, `PHP_RS_REDIS_TLS_CA` | TLS-enabled standalone Redis on loopback and the path to its CA certificate |
| `PHP_RS_REDIS_VECTOR_PORT` | Standalone Redis 8.4 or newer on loopback with vector-set commands enabled |

Use exactly two RedisArray nodes and run live checks serially.

```sh
cargo test --locked -p php-cli --test compat \
  --features ext-redis,ext-redis-igbinary,ext-redis-msgpack,ext-redis-lzf,ext-redis-lz4,ext-redis-zstd \
  -- redis:: --ignored --test-threads=1
```

## IMAP scenarios

Run offline checks with
`cargo test --locked -p php-cli --test compat --features ext-imap -- imap::`.
The live scenario deletes messages in the inbox. Use a disposable fixture only.
The baseline uses Dovecot 2.4.1 offering CRAM-MD5, PLAIN and LOGIN. Set the variables below and run the same command with `--ignored --test-threads=1`
after the filter.

| Environment variable | Fixture |
| --- | --- |
| `PHP_RS_IMAP_HOST` | IMAP/POP3 server hostname or IP (e.g. `127.0.0.1`) |
| `PHP_RS_IMAP_PORT` | Plain/STARTTLS IMAP port |
| `PHP_RS_IMAP_TLS_PORT` | IMAPS (implicit TLS) port (e.g. `993`) |
| `PHP_RS_POP3_PORT` | POP3 port (e.g. `110`) |
| `PHP_RS_IMAP_USER` | Mailbox username |
| `PHP_RS_IMAP_PASS` | Mailbox password |
| `PHP_RS_IMAP_DISPOSABLE` | Must be `1` to enable mailbox cleanup |

## MongoDB and SQL Server

Use a disposable MongoDB replica set with transactions enabled. Set
`PHP_RS_MONGODB_URI` and run `cargo test --locked -p php-cli --test compat --features ext-mongodb -- mongodb:: --ignored --test-threads=1`.
Omit `--ignored` for offline tests. The legacy BSON functions use the 1.21.5
extension baseline. The other scenarios use 2.1.0.

See [SQL Server](../docs/sqlsrv.md) for the Docker fixture and the offline
and live Cargo tests. Neither test requires PHP or an ODBC driver.
