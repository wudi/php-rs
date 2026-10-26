<?php
function id() { $r = fopen(__FILE__, "r"); preg_match('/#(\d+)/', (string)$r, $m); return (int)$m[1]; }
function probe($label, $fn) {
    $a = id(); ob_start(); try { var_dump($fn()); } catch (Throwable $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; } ob_end_clean(); $b = id();
    echo str_pad($label, 30), "ids=", $b - $a - 1, "\n";
}
probe("md5_file data", fn() => md5_file("data://text/plain,hi"));
probe("md5_file php://memory", fn() => md5_file("php://memory"));
probe("md5_file file://", fn() => md5_file("file://" . __FILE__));
probe("md5_file dir", fn() => @md5_file(__DIR__));
probe("md5_file unknown wrapper", fn() => @md5_file("zzz://x"));
