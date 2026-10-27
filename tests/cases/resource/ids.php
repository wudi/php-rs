<?php
// Zend's resource ids are monotonic: an internal stream open spends one even
// when the stream is closed before PHP sees it, so each probe reports the ids
// consumed between two fopen() calls (zend_list.c:36).
function id() {
    $r = fopen(__FILE__, "r");
    preg_match('/#(\d+)/', (string)$r, $m);
    return (int)$m[1];
}
function probe($label, $fn) {
    $a = id();
    ob_start();
    try { $fn(); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
    ob_end_clean();
    $b = id();
    echo str_pad($label, 26), "ids=", $b - $a - 1, "\n";
}

probe("include", fn() => include __FILE__ . ".inc");
probe("include missing", fn() => @include __FILE__ . ".nope");
probe("file_get_contents", fn() => file_get_contents(__FILE__));
probe("file_get_contents dir", fn() => @file_get_contents(__DIR__));
probe("file", fn() => file(__FILE__));
probe("readfile", fn() => readfile(__FILE__, false));
probe("file_put_contents", fn() => file_put_contents("/dev/null", "x"));
probe("md5_file", fn() => md5_file(__FILE__));
probe("parse_ini_file", fn() => @parse_ini_file(__FILE__ . ".ini"));
probe("scandir", fn() => scandir(__DIR__));
probe("scandir missing", fn() => @scandir(__DIR__ . "/nope"));
probe("opendir", fn() => opendir(__DIR__));
probe("opendir missing", fn() => @opendir(__DIR__ . "/nope"));
probe("dir", fn() => dir(__DIR__));
probe("glob", fn() => glob(__FILE__));
probe("is_file", fn() => is_file(__FILE__));
probe("stat", fn() => stat(__FILE__));
probe("data url", fn() => file_get_contents("data://text/plain,hi"));
probe("php://memory", fn() => fopen("php://memory", "r"));
