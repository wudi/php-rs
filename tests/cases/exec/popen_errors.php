<?php
// mode validation (file.c:800) and the pclose() stream check.
foreach (["x", "rw", "r+", "R"] as $m) {
    try {
        var_dump(popen("echo hi", $m));
    } catch (ValueError $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}

// one 'b' is stripped before the C library sees the mode
$h = popen("echo hi", "rb");
var_dump(fgets($h));
var_dump(pclose($h));

// pclose() on a handle that is already closed
$h = popen("echo hi", "r");
var_dump(fgets($h));
var_dump(pclose($h));
try {
    var_dump(pclose($h));
} catch (TypeError $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}

$h = popen("echo hi", "r");
fclose($h);
try {
    var_dump(pclose($h));
} catch (TypeError $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}

// pclose() accepts any open stream; a non-stream resource is a TypeError
$f = fopen("php://memory", "r");
var_dump(pclose($f));
$p = proc_open("true", [], $pipes);
try {
    var_dump(pclose($p));
} catch (TypeError $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
try {
    var_dump(pclose(1));
} catch (TypeError $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}

// fclose() on a popen handle closes the pipe and reaps the child first
$h = popen("sleep 0.1; echo child-err >&2", "r");
fclose($h);
echo "after\n";
