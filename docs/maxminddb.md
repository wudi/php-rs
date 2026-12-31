# Use MaxMind DB with php-rs

The built-in maxminddb extension targets PECL `maxminddb` 1.15.0. It opens
MaxMind DB files and exposes `MaxMind\Db\Reader`, `MaxMind\Db\Reader\Metadata`
and `MaxMind\Db\Reader\InvalidDatabaseException`. The reader is pure Rust and
builds on WASI.

## Enable the extension

Build `php-cli` with the `ext-maxminddb` Cargo feature:

```sh
cargo build --release --locked -p php-cli --features ext-maxminddb
export PATH="$PWD/target/release:$PATH"
php-rs -n --ri maxminddb
```

## Look up addresses

```php
<?php
$reader = new MaxMind\Db\Reader('/usr/local/share/GeoIP/GeoIP2-City.mmdb');
var_export($reader->get('1.2.3.4'));
[$record, $prefix] = $reader->getWithPrefixLen('1.2.3.4');
echo $reader->metadata()->databaseType, PHP_EOL;
$reader->close();
```

`get()` returns the decoded record, or `null` when the address is not in the
database. `getWithPrefixLen()` returns `[$record, $prefixLength]`. After
`close()`, further reads throw `BadMethodCallException`.

The decoder maps MaxMind DB types the same way as the C extension: arrays and
maps become PHP arrays, `uint64` values above `PHP_INT_MAX` become decimal
strings, `uint128` becomes a `0x` hex string, and `bytes` stay binary strings.

Hostile files cannot recurse without bound. Decoding stops at depth 512,
65,536 values, or 2 MiB of copied string and bytes payloads.

## Known differences

- `phpinfo()` reports the reader as a bundled implementation. The
  `MMDB_LIB_VERSION` constant stays `1.14.1` to match the PECL extension.
- IPv4 parsing accepts BSD `inet_aton` forms on every platform, matching
  macOS `getaddrinfo` with `AI_NUMERICHOST`. glibc rejects abbreviated forms
  and leading zeros. Map keys that are not strings are rejected as invalid
  data.
- Each database is read into memory outside the PHP `memory_limit`. Files
  larger than 1 GiB are rejected. Up to eight parsed databases, 256 MiB in
  total, stay cached in the process and are shared by later readers. A change
  to the file's size, timestamps or inode loads the new version.
