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

The pinned reference aborts on the inline UTF byte-matching case. Run
`cargo test --locked -p php-cli --test pcre` to check that php-rs rejects
the pattern at compilation and continues executing the script. The ordinary
`/u` modifier stays in the differential suite.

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

## Redis scenarios

Build php-rs with the optional module.

    cargo build -p php-cli --release --locked --features ext-redis

Use the pinned PHP 8.5.14-dev reference with phpredis 6.3.0 built against it.
Point `REF_PHP` at a wrapper that passes `-d extension=/absolute/path/to/redis.so`
to that PHP binary and forwards all arguments. Verify the reference reports
`phpversion('redis') === '6.3.0'` under `-n`.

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

Run the Redis cases serially with `tests/run.sh tests/cases/redis`.

For phpredis's complete RedisArray suite, start four isolated standalone nodes
and pass each port with a separate `--port` argument to
`tests/TestRedis.php --class redisarray`. The upstream suite repopulates its
shards. Start with empty fixture databases when running the differential cases
afterward.

The optional Cargo features `ext-redis-lzf`, `ext-redis-lz4` and
`ext-redis-zstd` enable the corresponding phpredis wire formats. Enable the
same codecs on the reference build. For an interoperability check, run
`tests/cases/redis/compression.php` with `PHP_RS_REDIS_CODEC_MODE=write` on
one interpreter and `PHP_RS_REDIS_CODEC_MODE=read` on the other, then swap them.

Enable `ext-redis-igbinary` and `ext-redis-msgpack` to test the corresponding
serializers. Load both PHP serializer extensions before loading a reference
phpredis built with both serializers enabled. Set
`PHP_RS_REDIS_BINARY_MODE=roundtrip` for the binary serializer differential
case. With an isolated standalone Redis fixture, run
`tests/cases/redis/binary_serializers.php` in `write` mode on one interpreter
and `read` mode on the other to check interoperability.

## IMAP scenarios

Build php-rs with the optional IMAP module:

    cargo build -p php-cli --release --locked --features ext-imap

Run the offline and real-server cases with `tests/run.sh tests/cases/imap`
against a reference PHP CLI with `ext-imap` enabled. Set these environment
variables to run `tests/cases/imap/imap_real_server.php` against a live
IMAP/POP3 server (for example, Dovecot or GreenMail in Docker):

| Environment variable | Fixture |
| --- | --- |
| `PHP_RS_IMAP_HOST` | IMAP/POP3 server hostname or IP (e.g. `127.0.0.1`) |
| `PHP_RS_IMAP_PORT` | Plain/STARTTLS IMAP port (default `143`) |
| `PHP_RS_IMAP_TLS_PORT` | Optional IMAPS (implicit TLS) port (e.g. `993`) |
| `PHP_RS_POP3_PORT` | Optional POP3 port (e.g. `110`) |
| `PHP_RS_IMAP_USER` | Mailbox username |
| `PHP_RS_IMAP_PASS` | Mailbox password |
