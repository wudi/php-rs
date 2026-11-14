<?php
// requires: zlib
$path = tempnam(sys_get_temp_dir(), "gzip-reader-");
try {
    $first = str_repeat("first\n", 4000);
    $second = str_repeat("second\0", 4000);
    $packed = gzencode($second);
    file_put_contents($path, gzencode($first) . $packed . "trailing bytes");
    $stream = gzopen($path, "rb");
    var_dump(gzseek($stream, strlen($first) - 2));
    var_dump(bin2hex(gzread($stream, 10)), gztell($stream), gzeof($stream));
    var_dump(gzseek($stream, 0), gzread($stream, 6));
    gzclose($stream);
    var_dump(file_get_contents("compress.zlib://$path") === $first . $second);

    $crc = strlen($packed) - 8;
    $packed[$crc] = chr(ord($packed[$crc]) ^ 1);
    file_put_contents($path, $packed);
    $stream = gzopen($path, "rb");
    var_dump(strlen(gzread($stream, 10)), gzread($stream, 32768));
    var_dump(gztell($stream), gzeof($stream), gzseek($stream, 0));
    gzclose($stream);
} finally {
    unlink($path);
}
