<?php
// requires: zlib
// zlib_fopen_wrapper.c: the compress.zlib:// wrapper, its context level
// option, the "+" rejection and the meta array.
$p = __DIR__ . "/wrapper_tmp.gz";
$data = str_repeat("the quick brown fox jumps over the lazy dog 0123456789\n", 200);
function write_at(int $level, string $p, string $data) {
    $ctx = stream_context_create(["zlib" => ["level" => $level]]);
    $fp = fopen("compress.zlib://$p", "w", false, $ctx);
    for ($i = 0; $i < 10; ++$i) {
        fwrite($fp, $data);
    }
    fclose($fp);
    $s = filesize($p);
    unlink($p);
    return $s;
}
$s1 = write_at(1, $p, $data);
$s9 = write_at(9, $p, $data);
$s0 = write_at(0, $p, $data);
var_dump($s9 < $s1, $s0 > $s1);
// a written handle is flushed with Z_SYNC_FLUSH on close, so the file is
// complete before it is read back
$ctx = stream_context_create(["zlib" => ["level" => 9]]);
$fp = fopen("zlib://$p", "w", false, $ctx);
fwrite($fp, $data);
fclose($fp);
var_dump(strlen(file_get_contents($p)));
$fp = fopen("compress.zlib://$p", "r");
var_dump(strlen(stream_get_contents($fp)));
$m = stream_get_meta_data($fp);
var_dump($m["stream_type"], $m["wrapper_type"]);
fclose($fp);
// reading and writing at the same time is rejected
var_dump(fopen("compress.zlib://$p", "r+"));
var_dump(file_get_contents("compress.zlib://$p") === $data);
unlink($p);
