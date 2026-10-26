<?php
function id() { $r = fopen(__FILE__, "r"); preg_match('/#(\d+)/', (string)$r, $m); return (int)$m[1]; }
function probe($label, $fn) {
    $a = id(); ob_start(); try { $fn(); } catch (Throwable $e) {} ob_end_clean(); $b = id();
    echo str_pad($label, 30), "ids=", $b - $a - 1, "\n";
}
probe("md5_file", fn() => md5_file(__FILE__));
probe("sha1_file", fn() => sha1_file(__FILE__));
probe("hash_file", fn() => hash_file("md5", __FILE__));
probe("hash_hmac_file", fn() => hash_hmac_file("md5", __FILE__, "k"));
probe("hash_file data://", fn() => hash_file("md5", "data://text/plain,hi"));
probe("hash_update_file", fn() => hash_update_file(hash_init("md5"), __FILE__));
probe("crc32_file", fn() => @crc32_file(__FILE__));
probe("md5_file missing", fn() => @md5_file(__DIR__ . "/nope"));
