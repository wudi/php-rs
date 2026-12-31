# Use zstd, LZ4, LZF, Brotli and Snappy with php-rs

The optional compression extensions target PECL `zstd` 0.20.0, `lz4` 0.8.2,
`lzf` 1.7.1 and `brotli` 0.21.1, and `snappy` 0.2.3 from php-ext-snappy.
Each codec is a separate Cargo feature: `ext-zstd`, `ext-lz4`, `ext-lzf`,
`ext-brotli` and `ext-snappy`. Zstd uses the `zstd` crate. LZ4 uses the
`rs-lz4` port. LZF uses a safe Rust port of liblzf that produces
the same compressed bytes as the library bundled with PECL LZF. Brotli uses
the `brotli` and `brotli-decompressor` crates for functions, stream wrappers,
output compression and APCu. Snappy uses a safe Rust implementation of the raw
block format.

## Enable the extensions

```sh
cargo build --release --locked -p php-cli --features ext-zstd,ext-lz4,ext-lzf,ext-brotli,ext-snappy
export PATH="$PWD/target/release:$PATH"
php-rs -n --ri zstd
```

Any one feature can be enabled on its own.

## One-shot codecs

```php
<?php
$plain = "compress me compress me";

$z = zstd_compress($plain, ZSTD_COMPRESS_LEVEL_DEFAULT);
echo zstd_uncompress($z), "\n";

$l = lz4_compress($plain);
echo lz4_uncompress($l), "\n";
echo lz4_uncompress_frame(lz4_compress_frame($plain)), "\n";

$f = lzf_compress($plain);
echo lzf_decompress($f), "\n";

$b = brotli_compress($plain);
echo brotli_uncompress($b), "\n";

$s = snappy_compress($plain);
echo snappy_uncompress($s), "\n";
```

Zstd accepts an optional dictionary. `zstd_uncompress()` stops after the first
complete frame and ignores trailing bytes, matching the PECL decoder. LZ4
`lz4_compress()` stores a native-endian uncompressed length unless `$extra` is
supplied. `lz4_compress_raw()` emits a plain LZ4 block and rejects levels
outside `1..12`. `lz4_compress_frame()` emits the standard LZ4 frame format
and applies the same optimal block-size and single-block independence rules as
`LZ4F_compressFrame`.

Brotli accepts an optional raw shared dictionary. `BROTLI_DICTIONARY_SUPPORT`
is `true`. `brotli_uncompress()` requires a complete stream and ignores
any trailing bytes. `BROTLI_VERSION_NUMBER` and `BROTLI_VERSION_TEXT` follow
the decoder bundled with PECL 0.21.1.

## Incremental contexts

`zstd_compress_init()` / `zstd_compress_add()` and the matching uncompress pair
use `Zstd\Compress\Context` and `Zstd\UnCompress\Context`. Brotli uses
`Brotli\Compress\Context` and `Brotli\UnCompress\Context`, with
`BROTLI_PROCESS`, `BROTLI_FLUSH` and `BROTLI_FINISH`. Dictionary contexts can
flush partway through a stream. Decoding keeps the shared prefix available
after the sliding window wraps, even if the caller releases the dictionary.
The incremental decoder can accept more data after a partial
`BROTLI_FINISH` call. An empty `brotli_compress_add()` call only drives
the encoder with `BROTLI_FINISH`.

## Streams and filters

`compress.zstd://` and `compress.brotli://` open the inner path immediately
and compress or decompress incrementally. Writes create the file on open,
`fflush()` flushes the encoder, and every close path finishes the frame.
Context options `level` and `dict` are honored. Nested schemes are checked
for `allow_url_fopen`, `open_basedir` and sandbox policy before the inner
wrapper opens. `lzf.compress` and `lzf.decompress` implement the PECL LZF
block filters.

## Output compression

When `zstd.output_compression` or `brotli.output_compression` is enabled and
the request `Accept-Encoding` matches, request startup installs
`ob_zstd_handler` or `ob_brotli_handler`. Built-in MIME exclusions skip already
compressed types. `ob_zstd_handler()` and `ob_brotli_handler()` also work when
started from user code.

## Known differences

- Brotli can choose different matches and produce different bytes and lengths
  than the PECL encoder. Use the same raw dictionary on both sides. The
  encoder uses the suffix that fits in its history window.
- Snappy output interoperates with the upstream library, but the compressed
  bytes can differ. A declared length that the input cannot possibly encode is
  rejected with a data error before any allocation.
- LZ4 reports library version `1.9.4` from the `rs-lz4` port; the reference
  build used `1.11.1`. Compressed sizes can differ by a few bytes when the
  libraries disagree.
- Differential PHPT cases that print `filesize(PHP_BINARY)` cannot match,
  because the php-rs and reference binaries have different sizes.
- `lzf.decompress` decodes the blocks written by `lzf.compress`. The upstream
  filter is unimplemented and produces no output.
- When `ext-apcu` is also enabled, `apc.serializer` accepts `zstd`, `lz4`,
  `brotli` and `snappy`. The selected codec compresses every stored array and
  object. Zstd, LZ4 and Brotli use the level set by
  `<codec>.apcu_compression_level`.
