<?php
$dir = sys_get_temp_dir().'/phprs-c-'.uniqid();
mkdir($dir);
$dir = realpath($dir);
$file = $dir . '/f.php';
$alias = $dir . '/a.php';
file_put_contents($file, '<?php return 17;');
symlink($file, $alias);
try {
    clearstatcache(true);
    var_dump(include_once $alias);
    $entries = realpath_cache_get();
    var_dump(isset($entries[$dir]), isset($entries[$file]), isset($entries[$alias]));
    var_dump(($entries[$alias]['realpath'] ?? null) === $file);
    var_dump(include_once $file);
    $size = realpath_cache_size();
    clearstatcache(true, $alias);
    var_dump($size > realpath_cache_size());
    var_dump(isset(realpath_cache_get()[$alias]));
    var_dump(require_once $alias);
    var_dump(isset(realpath_cache_get()[$alias]));
    var_dump($size === realpath_cache_size());
    clearstatcache(true);
    var_dump(@include_once ($dir . '/missing.php'));
    var_dump(isset(realpath_cache_get()[$dir . '/missing.php']));
} finally {
    unlink($alias);
    unlink($file);
    rmdir($dir);
}

$dir = sys_get_temp_dir().'/phprs-path-'.uniqid();
mkdir($dir);
$dir = realpath($dir);
mkdir("$dir/vendor");
mkdir("$dir/vendor/composer");
mkdir("$dir/src");
mkdir("$dir/src/nested");
file_put_contents("$dir/src/first.php", '<?php return 31;');
file_put_contents("$dir/src/second.php", '<?php return 32;');
symlink('src/nested', "$dir/link");
symlink('../second.php', "$dir/src/nested/alias.php");
try {
    clearstatcache(true);
    $src = "$dir/vendor/composer/../../src";
    var_dump(require_once "$src/first.php");
    var_dump(require_once "$src/second.php");
    $keys = realpath_cache_get();
    var_dump(($keys[$src]['realpath'] ?? null) === "$dir/src", isset($keys["$dir/src"]));
    var_dump(isset($keys["$dir/vendor/composer"]), isset($keys["$dir/vendor/composer/.."]));
    clearstatcache(true, $src);
    var_dump(isset(realpath_cache_get()[$src]), isset(realpath_cache_get()["$src/first.php"]));
    var_dump(include_once "$dir/link/../first.php");
    var_dump(include_once "$dir/link/alias.php");
    $keys = realpath_cache_get();
    var_dump(($keys["$dir/link"]['realpath'] ?? null) === "$dir/src/nested");
    var_dump(($keys["$dir/link/../second.php"]['realpath'] ?? null) === "$dir/src/second.php");
    var_dump(realpath("$dir/src/first.php/."), realpath("$dir/src/first.php/.."));
} finally {
    unlink("$dir/link");
    unlink("$dir/src/nested/alias.php");
    unlink("$dir/src/first.php");
    unlink("$dir/src/second.php");
    rmdir("$dir/src/nested");
    rmdir("$dir/src");
    rmdir("$dir/vendor/composer");
    rmdir("$dir/vendor");
    rmdir($dir);
}
