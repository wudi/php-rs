<?php
// realpath_cache_get()/realpath_cache_size() and clearstatcache()'s
// $clear_realpath_cache argument (zend_virtual_cwd.c:389, filestat.c:697).
// The entries' keys are the requested paths; their "realpath"/"expires"
// values vary, so only the shape is shown.
function shape(array $c): array {
    $out = [];
    foreach ($c as $k => $v) {
        $out[] = [substr($k, -12), $v['is_dir'], strlen($v['realpath']) > 0];
    }
    sort($out);
    return $out;
}

// the main script and every directory above it are seeded at startup
var_dump(shape(realpath_cache_get()));
var_dump(realpath_cache_size() > 0);

// realpath() adds the requested spelling, and keeps the resolved answer
$d = sys_get_temp_dir();
var_dump(realpath($d . '/../' . basename($d)) === realpath($d));
$before = array_keys(realpath_cache_get());

// clearstatcache() without the flag leaves the realpath buckets alone
clearstatcache();
var_dump(array_keys(realpath_cache_get()) === $before);

// clearstatcache(true, $path) drops only that path
clearstatcache(true, $d . '/../' . basename($d));
var_dump(in_array($d . '/../' . basename($d), array_keys(realpath_cache_get())));

// clearstatcache(true) drops everything
clearstatcache(true);
var_dump(realpath_cache_get());
