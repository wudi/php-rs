# Use UUID with php-rs

The built-in UUID extension targets PECL `uuid` 1.3.0. It generates and
inspects RFC 4122 / RFC 9562 identifiers with the same parse, format and
compare rules as util-linux `libuuid`. The implementation is pure Rust and
builds on WASI.

## Enable the extension

Build `php-cli` with the `ext-uuid` Cargo feature:

```sh
cargo build --release --locked -p php-cli --features ext-uuid
export PATH="$PWD/target/release:$PATH"
php-rs -n --ri uuid
```

## Create and inspect identifiers

```php
<?php
$id = uuid_create();                 // random version 4 by default
$time = uuid_create(UUID_TYPE_TIME); // version 1
$v7 = uuid_create(UUID_TYPE_TIME_V7);

var_dump(uuid_is_valid($id), uuid_type($id), uuid_variant($id));
echo uuid_mac($time), PHP_EOL;
echo uuid_time($time), PHP_EOL;

$dns = "6ba7b810-9dad-11d1-80b4-00c04fd430c8";
echo uuid_generate_md5($dns, "www.example.com"), PHP_EOL;
echo uuid_generate_sha1($dns, "www.example.com"), PHP_EOL;

$bin = uuid_parse($id);
echo uuid_unparse($bin), PHP_EOL;
```

`uuid_parse()` accepts the canonical 36-character form, including mixed
case. Bytes after the first NUL are ignored, matching `libuuid`
`uuid_parse()`. `uuid_unparse()` formats 16 raw bytes as lowercase hex.

`UUID_TYPE_DCE` and `UUID_TYPE_NAME` remain available and emit the same
deprecation as PECL.

## Known differences

- Version 1 node identifiers are random and locally administered. The
  library does not persist clock state under `/var/lib/libuuid` or talk to
  `uuidd`, so consecutive version 1 values stay unique inside one process
  but can differ from a host `libuuid` sequence.
- `uuid_compare()` returns `-1`, `0` or `1`. util-linux compares the node
  field with `memcmp()`, and some C libraries surface the raw byte
  difference; the sign still matches.
- Default `uuid_create()` uses the OS CSPRNG. If that source fails, the
  generator falls back to a version 1 value, matching `uuid_generate()`.
- Version 1, 6 and 7 timestamps use a process-local monotonic 100ns clock
  (`max(now, last+1)`), so values stay unique in-process without waiting
  for the wall clock. If the CSPRNG cannot fill version 6 or 7 random
  fields, those bytes are derived from the same clock instead of being
  left as zeros. A failed CSPRNG read for the version 1 node or clock
  sequence uses a fixed locally administered node and sequence `1`.
