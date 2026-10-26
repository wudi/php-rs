<?php
function id() { $r = fopen(__FILE__, "r"); preg_match('/#(\d+)/', (string)$r, $m); return (int)$m[1]; }
function probe($label, $fn) {
    $a = id(); ob_start(); try { $fn(); } catch (Throwable $e) {} ob_end_clean(); $b = id();
    echo str_pad($label, 30), "ids=", $b - $a - 1, "\n";
}
probe("highlight data", fn() => highlight_file("data://text/plain,<?php 1;", true));
probe("highlight file", fn() => highlight_file(__FILE__, true));
probe("strip data", fn() => php_strip_whitespace("data://text/plain,<?php 1;"));
probe("strip file", fn() => php_strip_whitespace(__FILE__));
probe("highlight missing", fn() => @highlight_file(__DIR__ . "/nope", true));
probe("strip missing", fn() => @php_strip_whitespace(__DIR__ . "/nope"));
