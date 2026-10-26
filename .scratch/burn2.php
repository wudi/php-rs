<?php
function id() { $r = fopen(__FILE__, "r"); preg_match('/#(\d+)/', (string)$r, $m); return (int)$m[1]; }
function probe($label, $fn) {
    $a = id();
    ob_start(); $fn(); ob_end_clean();
    $b = id();
    echo str_pad($label, 26), "consumed=", $b - $a - 1, "\n";
}
probe("spl DirectoryIterator", fn() => iterator_to_array(new DirectoryIterator(".")));
probe("spl FilesystemIterator", fn() => iterator_to_array(new FilesystemIterator(".")));
probe("spl RecursiveDirIterator", fn() => new RecursiveDirectoryIterator("."));
probe("glob", fn() => glob("*"));
probe("tmpfile", fn() => tmpfile());
probe("php://temp", fn() => fopen("php://temp", "r+"));
probe("php://memory", fn() => fopen("php://memory", "r+"));
probe("gzopen", fn() => gzopen(__FILE__, "rb"));
probe("hash_file", fn() => hash_file("md5", __FILE__));
probe("highlight_file", fn() => highlight_file(__FILE__, true));
probe("php_strip_whitespace", fn() => php_strip_whitespace(__FILE__));
probe("parse_ini_file", fn() => @parse_ini_file(__FILE__));
probe("get_headers", fn() => @get_headers("file://" . __FILE__));
probe("file_put_contents-append", fn() => file_put_contents("/dev/null", "x", FILE_APPEND));
probe("scandir", fn() => scandir("."));
probe("dir", function () { $d = dir("."); $d->close(); });
probe("mkdir", fn() => @mkdir("/tmp/nope-xyz"));
probe("unlink", fn() => @unlink("/tmp/nope-xyz"));
