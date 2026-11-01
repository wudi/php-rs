<?php
// open_basedir guards the plain-files wrappers and the stat/access helpers,
// and each site quotes the path as written.
$base = "php_rs_ob_case";
@mkdir("$base/ok", 0777, true);
@mkdir("$base/bad", 0777, true);
chdir("$base/ok");

// the basedir is relative, so the warning text stays stable across runs
ini_set('open_basedir', '..');

foreach ([
    'file_exists' => fn() => file_exists('../bad'),
    'file_get_contents' => fn() => file_get_contents('../bad'),
    'file' => fn() => file("../bad"),
    'chdir' => fn() => chdir('../bad'),
    'chmod' => fn() => chmod('../bad', 0777),
    'is_dir' => fn() => is_dir('../bad'),
    'is_readable' => fn() => is_readable('../bad'),
    'is_writable' => fn() => is_writable('../bad'),
    'filesize' => fn() => filesize('../bad'),
    'scandir' => fn() => scandir('../bad'),
    'glob' => fn() => glob('../*'),
] as $name => $f) {
    echo "-- $name --\n";
    var_dump($f());
}

chdir("../..");
@rmdir("$base/ok");
@rmdir("$base/bad");
@rmdir($base);
