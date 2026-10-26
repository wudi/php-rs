<?php
function id() { $r = fopen(__FILE__, "r"); preg_match('/#(\d+)/', (string)$r, $m); return (int)$m[1]; }
function probe($label, $fn) {
    $a = id();
    ob_start(); try { $fn(); } catch (Throwable $e) {} ob_end_clean();
    $b = id();
    echo str_pad($label, 32), "consumed=", $b - $a - 1, "\n";
}
probe("fgc php://temp", fn() => file_get_contents("php://temp"));
probe("fgc php://memory", fn() => file_get_contents("php://memory"));
probe("fgc data://", fn() => file_get_contents("data://text/plain,hi"));
probe("highlight data://", fn() => highlight_file("data://text/plain,<?php 1;", true));
probe("include data://", fn() => @include "data://text/plain,<?php \$y=1;");
probe("fpc php://temp", fn() => file_put_contents("php://temp", "x"));
probe("parse_ini_string", fn() => parse_ini_string("a=1"));
probe("parse_ini_file", fn() => parse_ini_file(__FILE__));
probe("fgc file://", fn() => file_get_contents("file://" . __FILE__));
probe("copy", fn() => copy(__FILE__, "/dev/null"));
probe("fopen read + fclose", fn() => fclose(fopen(__FILE__, "r")));
probe("tempnam", fn() => tempnam("/tmp", "zz"));
probe("sys_get_temp_dir", fn() => sys_get_temp_dir());
probe("tmpfile+close", function () { $f = tmpfile(); fclose($f); });
