<?php
function id() { $r = fopen(__FILE__, "r"); preg_match('/#(\d+)/', (string)$r, $m); return (int)$m[1]; }
function probe($label, $fn) {
    $a = id(); ob_start(); try { $fn(); } catch (Throwable $e) {} ob_end_clean(); $b = id();
    echo str_pad($label, 30), "ids=", $b - $a - 1, "\n";
}
probe("parse_ini_file ok", fn() => parse_ini_file(__FILE__ . ".ini"));
probe("parse_ini_file dir", fn() => @parse_ini_file(__DIR__));
probe("parse_ini_file missing", fn() => @parse_ini_file(__DIR__ . "/nope"));
probe("parse_ini_file data", fn() => @parse_ini_file("data://text/plain,a=1"));
