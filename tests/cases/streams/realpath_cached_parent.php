<?php
$root = sys_get_temp_dir() . '/' . uniqid('realpath-parent-');
mkdir($root);
$root = realpath($root);
$parent = "$root/parent";
$leaf = "$parent/file";

try {
    mkdir($parent);
    mkdir("$root/replacement");
    touch($leaf);
    touch("$root/replacement/file");
    clearstatcache(true);
    var_dump(realpath($parent) === $parent);
    var_dump(realpath($leaf) === $leaf);
    clearstatcache(true, $leaf);

    // Change the directory from another process so these buckets stay cached.
    $command = '/bin/mv ' . escapeshellarg($parent) . ' ' . escapeshellarg("$root/original")
        . ' && /bin/ln -s replacement ' . escapeshellarg($parent);
    exec($command, $output, $status);
    if ($status !== 0) {
        throw new RuntimeException('Could not replace the test directory');
    }

    var_dump(realpath($leaf) === $leaf);
    clearstatcache(true, $parent);
    clearstatcache(true, $leaf);
    var_dump(realpath($leaf) === "$root/replacement/file");
} finally {
    @unlink($parent);
    @unlink("$root/original/file");
    @unlink("$root/replacement/file");
    @unlink($leaf);
    @rmdir($parent);
    @rmdir("$root/original");
    @rmdir("$root/replacement");
    @rmdir($root);
}
