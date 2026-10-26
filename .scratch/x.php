<?php
function id() { $r = fopen(__FILE__, "r"); preg_match('/#(\d+)/', (string)$r, $m); return (int)$m[1]; }
function probe($label, $fn) {
    $a = id();
    $c0 = count(get_resources());
    ob_start(); try { $fn(); } catch (Throwable $e) {} ob_end_clean();
    $b = id();
    echo str_pad($label, 30), "consumed=", $b - $a - 1, " live-delta=", count(get_resources()) - $c0 - 1, "\n";
}
probe("opendir empty", fn() => opendir(""));
probe("dir empty", fn() => dir(""));
probe("scandir empty", fn() => scandir(""));
probe("opendir ok", fn() => opendir("."));
probe("dir ok", fn() => dir("."));
probe("scandir ok", fn() => scandir("."));
probe("scandir explicit ctx", fn() => scandir(".", 0, stream_context_create()));
probe("scandir null ctx", fn() => scandir(".", 0, null));
probe("file_get_contents", fn() => file_get_contents(__FILE__));
probe("file_put_contents", fn() => file_put_contents("/dev/null", "x"));
probe("include", fn() => include __FILE__ . ".inc");
probe("include_once missing", fn() => @include_once __FILE__ . ".nope");
probe("parse_ini_file", fn() => @parse_ini_file(__FILE__));
probe("file_get_contents missing", fn() => @file_get_contents(__FILE__ . ".nope"));
probe("opendir missing", fn() => @opendir("/nope-xyz"));
probe("scandir missing", fn() => @scandir("/nope-xyz"));
probe("dir missing", fn() => @dir("/nope-xyz"));
