<?php
$payload = str_repeat("The quick brown fox jumps over the lazy dog.\n", 4000);
$n = 20;

function bench(string $label, callable $fn, int $n): void {
    $start = hrtime(true);
    for ($i = 0; $i < $n; $i++) {
        $fn();
    }
    $ms = (hrtime(true) - $start) / 1e6;
    printf("%s %.2f ms\n", $label, $ms);
}

if (extension_loaded('zstd')) {
    bench('zstd_compress', fn() => zstd_compress($payload), $n);
    $z = zstd_compress($payload);
    bench('zstd_uncompress', fn() => zstd_uncompress($z), $n);
}
if (extension_loaded('lz4')) {
    bench('lz4_compress', fn() => lz4_compress($payload), $n);
    $l = lz4_compress($payload);
    bench('lz4_uncompress', fn() => lz4_uncompress($l), $n);
    bench('lz4_compress_frame', fn() => lz4_compress_frame($payload), $n);
}
if (extension_loaded('lzf')) {
    bench('lzf_compress', fn() => lzf_compress($payload), $n);
    $f = lzf_compress($payload);
    bench('lzf_decompress', fn() => lzf_decompress($f), $n);
}
if (extension_loaded('brotli')) {
    bench('brotli_compress_6', fn() => brotli_compress($payload, 6), 5);
    $b = brotli_compress($payload, 6);
    bench('brotli_uncompress', fn() => brotli_uncompress($b), $n);
}
if (extension_loaded('snappy')) {
    bench('snappy_compress', fn() => snappy_compress($payload), $n);
    $s = snappy_compress($payload);
    bench('snappy_uncompress', fn() => snappy_uncompress($s), $n);
}
