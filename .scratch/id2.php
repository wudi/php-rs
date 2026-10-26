<?php
// Warm the default context first so fopen() never allocates it mid-probe.
stream_context_get_default();
function id() { $r = fopen(__FILE__, "r"); preg_match('/#(\d+)/', (string)$r, $m); return (int)$m[1]; }
function probe($label, $fn) {
    $a = id();
    $c0 = count(get_resources());
    ob_start(); $ret = null; try { $ret = $fn(); } catch (Throwable $e) {} ob_end_clean();
    $b = id();
    $visible = count(get_resources()) - $c0 - 1; // minus the second id() stream
    echo str_pad($label, 30), "ids=", $b - $a - 1, " visible=", $visible,
         " burned=", $b - $a - 1 - $visible, "\n";
}
probe("nothing", fn() => null);
probe("opendir ok", fn() => opendir("."));
probe("opendir+closedir", fn() => closedir(opendir(".")));
probe("dir ok", fn() => dir("."));
probe("dir+close", function () { $d = dir("."); $d->close(); });
probe("scandir ok", fn() => scandir("."));
probe("file_get_contents", fn() => file_get_contents(__FILE__));
probe("file", fn() => file(__FILE__));
probe("readfile", fn() => readfile(__FILE__));
probe("file_put_contents", fn() => file_put_contents("/dev/null", "x"));
probe("fopen", fn() => fopen(__FILE__, "r"));
probe("copy", fn() => copy(__FILE__, "/dev/null"));
probe("include", fn() => include __FILE__ . ".inc");
probe("hash_file", fn() => hash_file("md5", __FILE__));
probe("highlight_file", fn() => highlight_file(__FILE__, true));
probe("parse_ini_file", fn() => parse_ini_file(__FILE__));
probe("spl DirectoryIterator", fn() => new DirectoryIterator("."));
probe("fgc php://temp", fn() => file_get_contents("php://temp"));
probe("fgc data://", fn() => file_get_contents("data://text/plain,hi"));
probe("fopen php://temp", fn() => fopen("php://temp", "r+"));
probe("gzopen", fn() => gzopen(__FILE__, "rb"));
