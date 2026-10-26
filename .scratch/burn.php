<?php
// consumed = ids burned by one call, measured as the delta between two fopens.
function id() { $r = fopen(__FILE__, "r"); preg_match('/#(\d+)/', (string)$r, $m); return (int)$m[1]; }
function probe($label, $fn) {
    $a = id();
    ob_start(); $fn(); ob_end_clean();
    $b = id();
    echo str_pad($label, 22), "consumed=", $b - $a - 1, "\n";
}
probe("nothing", fn() => null);
probe("include", fn() => include __FILE__ . ".inc");
probe("file_get_contents", fn() => file_get_contents(__FILE__));
probe("file", fn() => file(__FILE__));
probe("readfile", fn() => readfile(__FILE__));
probe("fopen+fclose", fn() => fclose(fopen(__FILE__, "r")));
probe("file_put_contents", fn() => file_put_contents("/dev/null", "x"));
probe("scandir", fn() => scandir("."));
probe("glob", fn() => glob("*"));
probe("is_file", fn() => is_file(__FILE__));
probe("stat", fn() => stat(__FILE__));
probe("eval", fn() => eval("1;"));
probe("md5_file", fn() => md5_file(__FILE__));
probe("filesize", fn() => filesize(__FILE__));
probe("opendir+closedir", fn() => closedir(opendir(".")));
probe("dir+close", function () { $d = dir("."); $d->close(); });
probe("stream_get_contents", fn() => stream_get_contents(fopen(__FILE__, "r")));
probe("copy", fn() => copy(__FILE__, "/dev/null"));
probe("filemtime", fn() => filemtime(__FILE__));
probe("scandir-null-ctx", fn() => scandir(".", 0, null));
