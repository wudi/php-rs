# Testing on Linux (Docker)

The workspace build links macOS dylibs, so `cargo build`, `cargo test` and the
differential suites run locally on macOS only. Linux behavior — `#[cfg]`d code
paths such as the socket backend — is checked in a Debian container that binds
the repo at `/src` and a php-src checkout at `/php-src`.

Everything needed is in [`docker/linux-test`](../docker/linux-test):
`Dockerfile` (builder), `reference.Dockerfile` (a Linux reference PHP built from
the pinned php-src), the link stubs and the pdo_mysql stand-in.

## Build the images

```bash
docker build -t php-rs-linux-builder docker/linux-test
docker build -t php-rs-linux-ref -f docker/linux-test/reference.Dockerfile docker/linux-test
```

`php-rs-linux-ref` is the builder image plus a PHP CLI built from php-src
`50207d1f5ad` (cloned from GitHub at build time, so the build needs network) —
the same revision the engine targets — linked against the same
Debian libraries the engine links, with the extension set the engine implements
(intl, gd, zip, ldap, gmp, snmp, tidy, ffi, dba, odbc, pdo_*, pgsql, xsl, …).
It lives at `/opt/php-reference/bin/php` and is exported as `REF_PHP`, so the
same image both builds php-rs and provides the Linux differential reference.

The reference build runs with the real `cc`; only that build step overrides the
`PATH` that contains the test link shim.

## Start the container

```bash
docker run -d --name php-rs-linux \
  -v "$PWD:/src" \
  -v "$HOME/Sourcecode/php-src:/php-src" \
  -v php-rs-linux-target:/build/target \
  -w /src php-rs-linux-ref sleep infinity
```

The named volume keeps `/build/target` between runs; `docker volume rm
php-rs-linux-target` resets it. The image already sets `CARGO_TARGET_DIR`, the
`cc` link shim on `PATH`, the pdo_mysql stand-in variables and `REF_PHP`.

## Constants tables

Two tables are committed because the values are C header values, not PHP ones:
`AF_INET6` is 30 on macOS and 10 on Linux, `SO_BINDTODEVICE` 4404 vs 25,
`SOL_SOCKET` 0xffff vs 1, and a build without an extension does not define its
constants at all.

- `crates/php-engine/src/builtins/stub_consts.rs` — macOS, from
  `/opt/homebrew/bin/php`.
- `crates/php-engine/src/builtins/stub_consts_linux.rs` — Linux, from the
  reference image. `builtins/mod.rs` selects it for `target_os = "linux"`.

Regenerate the Linux table in the reference image; the output must reproduce
the committed file byte for byte:

```bash
docker run --rm -v "$PWD:/src" -w /src php-rs-linux-ref \
  /opt/php-reference/bin/php scripts/gen_stub_constants.php \
  /opt/php-reference/bin/php \
  crates/php-engine/src/builtins/stub_consts_linux.rs
```

## Build and run

```bash
docker exec -w /src php-rs-linux cargo build --release -p php-cli

# php-src PHPT suite (self-checking against --EXPECT--)
docker exec -w /src php-rs-linux /build/target/release/php-rs \
  /php-src/run-tests.php -P /php-src/ext/sockets

# Rust tests; the cli-server tests exercise per-request VM/timer shutdown
docker exec -w /src php-rs-linux cargo test --release -p php-cli --test server

# Core storage tests (default providers)
docker exec -w /src php-rs-linux cargo test --release -p php-engine --lib slot::tests
docker exec -w /src php-rs-linux cargo test --release -p php-engine --lib args::tests

# Differential suites against the Linux reference
docker exec -w /src php-rs-linux env \
  PHP_RS=/build/target/release/php-rs REF_PHP=/opt/php-reference/bin/php \
  python3 -I scripts/phpt.py -j 16 /php-src/ext/sockets
```

`tests/run.sh` assumes `target/release/php-rs`; use `scripts/phpt.py` with
`PHP_RS`/`REF_PHP`, or `ln -s /build/target /src/target` inside the container.
Root-guarded PHPT tests can be run as an unprivileged user
(`docker exec -u nobody`); in the container even `nobody` may bind port 80, so
`socket_create_listen-nobind` still skips.

The build script emits native archive link directives in compilation order.
DOM must precede its Lexbor dependency: the default-provider engine unit-test
binary otherwise has unresolved CSS/HTML symbols on ELF linkers, even though
the same source links with macOS's archive resolution. Both libraries use the
vendored source; fixing their order requires no replacement symbols.

## Baseline (2026-11-24)

| suite | macOS | Linux |
|---|---|---|
| `ext/sockets` (119 tests) | 72 passed / 47 skipped / 0 failed | 92 passed / 27 skipped / 0 failed |

The extra Linux passes are Linux-only tests and options (AF_PACKET, ICMP,
UDP_SEGMENT, RFC 3678 multicast, SO_MEMINFO, TCP_CONGESTION). The remaining
skips are Windows/BSD-only tests, online tests, root guards, FreeBSD-only
options (`SO_ACCEPTFILTER`, `TCP_FUNCTION_BLK`, `SOL_FILTER`) and
`mcast_ipv6_recv*` in a container without an IPv6 multicast route.

## What the shims are for

- **`cc-link-stub` + `link_stubs.c`**: bookworm's libraries predate symbols
  the reference build links (`zip_file_is_seekable`, `PQclosePrepared` and
  friends, the sodium aegis AEADs, `sqlite3_stmt_explain`,
  `mysql_real_escape_string_quote`). The wrapper appends one stub object to
  link commands only; the affected builtins are not exercised by the socket
  tests.
- **`mysql-fake` + `PHPRS_MYSQL_SHIM_STUB`**: bookworm's MariaDB client lacks
  the API `third_party/pdo_mysql/mysql_shim.c` compiles against, so `build.rs`
  compiles a no-op stand-in instead. pdo_mysql/mysqli do not work in this
  image, and the binary is for tests, not a Linux product target.
- **`bzip2.pc`**: `libbz2-dev` ships no pkg-config file, so `bzip2-sys` would
  build its vendored libbz2 with `BZ_NO_STDIO` and the link would miss
  `BZ2_bzread`. The image writes the `.pc` file so the system library is used.
- **ICU 72**: `TimeZone::getIanaID` exists only from ICU 74; `intl_shim.cpp`
  falls back to the CLDR id.
