<?php
$path = tempnam(sys_get_temp_dir(), 'inc');
$link = $path . '.link';
$next = $path . '.next';
try {
    file_put_contents($path, '<?php return "one";');
    symlink($path, $link);
    var_dump(include $link);
    var_dump(include_once $path);
    file_put_contents($next, '<?php return "two";');
    rename($next, $path);
    clearstatcache(true);
    var_dump(require $link);
    var_dump(require_once $path);
    unlink($path);
    mkdir($path);
    clearstatcache(true);
    var_dump(@include $link);
    rmdir($path);
    clearstatcache(true);
    var_dump(@include $link);
    file_put_contents($path, '<?php return "end";');
    clearstatcache(true);
    var_dump(include 'file://' . $path);
} finally {
    @unlink($link);
    @unlink($next);
    @unlink($path);
    @rmdir($path);
}
