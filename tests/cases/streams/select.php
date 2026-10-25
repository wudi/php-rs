<?php
// stream_select: by-ref array rewrite, key preservation, timeouts and the
// error order of streamsfuncs.c:730.

// a plain file is always ready
$r = [fopen(__FILE__, "r")];
$w = $e = null;
var_dump(stream_select($r, $w, $e, 0), count($r), $w, $e);
fclose($r[0]);

// keys survive the rewrite
$f = fopen(__FILE__, "r");
$r = [1 => $f, "myindex" => $f];
$w = $e = null;
stream_select($r, $w, $e, 0);
var_dump(array_keys($r));

// buffered data short-circuits the syscall and empties the other sets
fread($f, 1);
$w = [$f];
$e = [$f];
var_dump(stream_select($r, $w, $e, 0), count($r), count($w), count($e));
fclose($f);

// a timeout with no data returns 0
$r = [fopen(__FILE__, "r")];
$w = $e = null;
$pair = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$r = [$pair[0]];
var_dump(stream_select($r, $w, $e, 0, 1000));
fclose($pair[0]);
fclose($pair[1]);

// php://temp is selectable through its tmpfile cast, php://memory is not
$t = fopen("php://temp", "r+");
fwrite($t, "hi");
fseek($t, 0);
$r = [$t];
var_dump(stream_select($r, $w, $e, 0));

// errors: a non-resource entry is a TypeError, no selectable stream a
// ValueError, and the timeouts are validated last
foreach ([[1], [fopen("php://memory", "r+")]] as $bad) {
    $r = $bad;
    try {
        stream_select($r, $w, $e, 0);
    } catch (Throwable $t) {
        echo get_class($t), ": ", $t->getMessage(), "\n";
    }
}
$r = [fopen(__FILE__, "r")];
foreach ([[-1, 0], [0, -1], [null, 1]] as [$s, $u]) {
    try {
        stream_select($r, $w, $e, $s, $u);
    } catch (Throwable $t) {
        echo get_class($t), ": ", $t->getMessage(), "\n";
    }
}
