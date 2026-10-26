<?php
function id() { $r = fopen(__FILE__, "r"); preg_match('/#(\d+)/', (string)$r, $m); return (int)$m[1]; }
function probe($label, $fn) {
    $a = id(); ob_start(); try { $fn(); } catch (Throwable $e) { echo "  ERR ", $e->getMessage(), "\n"; } ob_end_clean(); $b = id();
    echo str_pad($label, 28), "ids=", $b - $a - 1, "\n";
}
probe("opendir glob://", fn() => opendir("glob://*"));
probe("scandir glob://", fn() => scandir("glob://*"));
probe("spl DirIter glob://", fn() => new DirectoryIterator("glob://*"));
probe("opendir glob:// nomatch", fn() => @opendir("glob://zz*"));
probe("scandir glob:// nomatch", fn() => @scandir("glob://zz*"));
