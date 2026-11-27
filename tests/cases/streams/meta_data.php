<?php
// stream_get_meta_data: same keys, same order, same values as php.

function show($h, $tag) {
    echo "== $tag\n";
    foreach (stream_get_meta_data($h) as $k => $v) {
        if ($k === "uri") {
            // the temp path is random; show only whether it is echoed verbatim
            $v = (str_contains($v, "/") ? "<path>" : $v);
        }
        echo "$k=", var_export($v, true), "\n";
    }
}

// plain files: mode normalization and the uri
// the differential runner runs both binaries at once, so the scratch file
// must not be shared between them
$path = __DIR__ . "/meta_data_tmp_" . getmypid() . ".txt";
file_put_contents($path, str_repeat("abcdefghij", 2000));
foreach (["r", "w", "a", "r+", "w+", "a+", "rb", "r+b", "rt"] as $m) {
    $h = fopen($path, $m);
    show($h, "plainfile $m");
    fclose($h);
}
// "x" only works on a path that does not exist yet
unlink($path);
$h = fopen($path, "x");
show($h, "plainfile x");
fclose($h);
$h = fopen("file://" . $path, "r");
show($h, "file:// r");
fclose($h);
file_put_contents($path, str_repeat("abcdefghij", 2000));

// unread_bytes after a partial read, and eof after reading to the end
$h = fopen($path, "r");
show($h, "plainfile fresh");
fread($h, 10);
show($h, "plainfile after fread 10");
fread($h, 8192);
show($h, "plainfile after fread 8192");
fseek($h, 0);
show($h, "plainfile after rewind");
fread($h, 100000);
show($h, "plainfile after read all");
fclose($h);
unlink($path);

// php://memory and php://temp
foreach (["r", "w", "a", "r+", "w+", "a+"] as $m) {
    $h = fopen("php://memory", $m);
    show($h, "memory $m");
    fclose($h);
}
$h = fopen("php://memory", "r+");
fwrite($h, "hello world");
rewind($h);
fread($h, 3);
show($h, "memory r+ after fread 3");
fread($h, 100);
show($h, "memory r+ after eof");
fclose($h);

foreach (["r", "w+", "a+"] as $m) {
    $h = fopen("php://temp", $m);
    show($h, "temp $m");
    fclose($h);
}
$h = fopen("php://temp/maxmemory:5", "w+");
fwrite($h, "0123456789");
show($h, "temp spilled");
fclose($h);

// stdio constants
show(STDIN, "STDIN");
show(STDERR, "STDERR");

// popen handles carry neither wrapper nor uri; the child must not read stdin
// (it would eat the differential runner's test list)
$p = popen("printf abc", "r");
show($p, "popen r");
// Drain after observing metadata so closing the pipe cannot race the child
// write and append an unrelated shell I/O error to the compared output.
stream_get_contents($p);
fclose($p);
$p = popen("cat > /dev/null", "w");
show($p, "popen w");
fclose($p);

// data:// carries the parsed wrapper_data
foreach (["data://text/plain,hello", "data://text/plain;base64,aGVsbG8=", "data://text/plain;charset=utf-8;base64,aGVsbG8=", "data:,x"] as $u) {
    $h = fopen($u, "r");
    show($h, $u);
    fclose($h);
}
