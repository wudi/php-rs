<?php
// requires: zlib
// Framing, block selection, dictionary accounting and context reset.
$dict = "prefix\0words";
$options = ["dictionary" => $dict, "memory" => 1, "window" => 9];
$def = deflate_init(ZLIB_ENCODING_DEFLATE, $options);
$data = str_repeat($dict . "\xff", 30);
$packed = deflate_add($def, $data, ZLIB_FINISH);
echo bin2hex($packed), "\n";
foreach ([0, 1, 2, 5, 6] as $split) {
    $inf = inflate_init(ZLIB_ENCODING_DEFLATE, $options);
    $a = inflate_add($inf, substr($packed, 0, $split));
    $b = inflate_add($inf, substr($packed, $split), ZLIB_FINISH);
    var_dump($a . $b === $data, inflate_get_read_len($inf), inflate_get_status($inf));
}
var_dump(gzuncompress(deflate_add($def, $data, ZLIB_FINISH)) === $data);

$bytes = str_repeat("\0", 125);
for ($i = 0; $i < 5200; ++$i) {
    $bytes .= md5((string) $i, true);
}
foreach ([ZLIB_FIXED, ZLIB_FILTERED, ZLIB_HUFFMAN_ONLY, ZLIB_RLE] as $strategy) {
    $def = deflate_init(ZLIB_ENCODING_GZIP, ["strategy" => $strategy]);
    $packed = deflate_add($def, $bytes, ZLIB_SYNC_FLUSH) . deflate_add($def, "", ZLIB_FINISH);
    var_dump(md5($packed), gzdecode($packed) === $bytes);
}
$def = deflate_init(ZLIB_ENCODING_RAW, ["level" => 0]);
$packed = deflate_add($def, substr($bytes, 0, 70000), ZLIB_NO_FLUSH);
$packed .= deflate_add($def, "12345", ZLIB_SYNC_FLUSH);
$packed .= deflate_add($def, "", ZLIB_FINISH);
var_dump(md5($packed), strlen(gzinflate($packed)));

$stream = fopen("php://memory", "w+");
$filter = stream_filter_append($stream, "zlib.deflate", STREAM_FILTER_WRITE, ["level" => 0, "memory" => 1]);
fwrite($stream, $bytes);
stream_filter_remove($filter);
rewind($stream);
$packed = stream_get_contents($stream);
var_dump(md5($packed), gzinflate($packed) === $bytes);
fclose($stream);

$path = tempnam(sys_get_temp_dir(), "gzip-");
try {
    foreach (["w0", "wF", "wT"] as $mode) {
        $stream = gzopen($path, $mode);
        gzwrite($stream, "abc");
        gzseek($stream, 125);
        gzwrite($stream, substr($bytes, 125));
        fflush($stream);
        gzwrite($stream, "end");
        gzclose($stream);
        var_dump(md5_file($path), strlen(file_get_contents("compress.zlib://$path")));
    }
    $context = stream_context_create(["zlib" => ["level" => 11]]);
    $stream = fopen("compress.zlib://$path", "w", false, $context);
    var_dump(fwrite($stream, "abc"), fflush($stream), fclose($stream), file_get_contents($path));
} finally {
    unlink($path);
}
