<?php
function show($l, $v) {
    // the probe dir is unique per run; mask it so both runs compare equal
    global $d;
    if (is_string($d) && is_string($v)) { $v = str_replace($d, 'PROBE', $v); }
    echo $l, " => "; var_export($v); echo "\n";
}

foreach ([
    ["a/b/c.php", ""],
    ["a/b/", ""],
    ["a/b", "b"],
    ["a/b/", "b"],
    ["a/bb", "b"],
    ["c.php", ".php"],
    ["c.php", "php"],
    ["", ""],
    ["/", ""],
    ["///", ""],
    [".", ""],
    ["..", ""],
    ["file.tar.gz", ".gz"],
    ["abc", "bc"],
    ["abc", "abc"],
    ["abc", "xabc"],
    ["a//b//c", ""],
    ["//a", ""],
    ["a/b/c.php", "c.php"],
    [".php", ".php"],
    ["a.php.php", ".php"],
    ["a/b/c.php", ".PHP"],
] as [$p, $s]) {
    show("b[$p|$s]", basename($p, $s));
}

foreach (["a/b/c", "a/b/c/", "a", "/", "", "a/b", "..", ".", "///", "a//b", "/foo/bar", "foo", "a/b/c/d"] as $p) {
    echo "d[$p]";
    foreach ([1, 2, 3, 10] as $n) { echo " $n=", var_export(dirname($p, $n), true); }
    echo "\n";
}
foreach ([0, -1] as $n) {
    try { dirname("a/b/c", $n); } catch (ValueError $e) { echo "levels $n: ", $e->getMessage(), "\n"; }
}

foreach (["a/b/c.php", "a/b/c", "c.php", "/a/b/", "", ".", "..", "a/b/c.tar.gz", "/foo", "a/b/.hidden", "a/b/c.", ".gitignore", "a/b/c.php/", "/", "a/b/.", "noext", "///a///b"] as $p) {
    echo "pi[$p] "; var_export(pathinfo($p)); echo "\n";
}
echo "flag d: "; var_export(pathinfo("a/b/c.php", PATHINFO_DIRNAME)); echo "\n";
echo "flag be: "; var_export(pathinfo("a/b/c.php", PATHINFO_BASENAME | PATHINFO_EXTENSION)); echo "\n";
echo "flag 0: "; var_export(pathinfo("a/b/c.php", 0)); echo "\n";
echo "flag f: "; var_export(pathinfo("a/b/c.php", PATHINFO_FILENAME)); echo "\n";
echo "flag e: "; var_export(pathinfo("a/b/c", PATHINFO_EXTENSION)); echo "\n";
echo "flag dot: "; var_export(pathinfo(".gitignore", PATHINFO_EXTENSION)); echo "\n";

$d = sys_get_temp_dir() . "/fsprobe_path_" . getmypid() . "_" . mt_rand();
@mkdir($d);
file_put_contents("$d/f.txt", "hi");
chdir($d);
show("rel", realpath("f.txt"));
show("dot", realpath("./f.txt"));
show("miss", realpath("nope"));
show("empty", realpath("") === realpath("."));
show("here", realpath(".") === getcwd());
show("up", realpath("..") === dirname(getcwd()));
show("root", realpath("/"));
show("trail", realpath("f.txt/"));
symlink("f.txt", "$d/rel");
show("link", realpath("$d/rel") === realpath("$d/f.txt"));
symlink("$d/missing", "$d/dang");
show("dang", realpath("$d/dang"));
@unlink("$d/rel"); @unlink("$d/dang"); @unlink("$d/f.txt"); @rmdir($d);
