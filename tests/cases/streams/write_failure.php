<?php
// Writing to a pipe whose reader is gone fails with EPIPE inside the write op.
// "true" exits immediately, so the reader end is closed before we write.
$h = popen("true", "w");
usleep(200000);
var_dump(fwrite($h, "hello"));
var_dump(fwrite($h, str_repeat("x", 20000)));
var_dump(fflush($h));
var_dump(fclose($h));

// A stream opened for reading has an fd the write op cannot use: EBADF.
$path = __DIR__ . "/write_fail_tmp.txt";
file_put_contents($path, "abcdef");
$r = fopen($path, "r");
var_dump(fwrite($r, "abc"));
var_dump(fwrite($r, str_repeat("y", 100)));
var_dump(fprintf($r, "%s", "zz"));
fclose($r);
unlink($path);

// The RFC2397 ops have no write at all, which is the other notice.
$d = fopen("data://text/plain,hi", "r");
var_dump(fwrite($d, "abc"));
fclose($d);

// php://memory in "r" mode fails silently, but a zero-length write succeeds.
$m = fopen("php://memory", "r");
var_dump(fwrite($m, "abc"));
var_dump(fwrite($m, ""));
fclose($m);
