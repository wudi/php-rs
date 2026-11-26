<?php
function warning_bucket_offsets($compact) {
    echo $compact ? "compact\n" : "holes\n";
    $map = new WeakMap;
    $keys = [];
    for ($i = 0; $i < 8; $i++) {
        $keys[] = $key = new stdClass;
        $map[$key] = $i === 5 ? '!' : $i;
    }
    $extra = new stdClass;
    set_error_handler(function ($errno, $message) use ($map, $keys, $extra, $compact) {
        echo $message, "\n";
        unset($map[$keys[0]], $map[$keys[1]], $map[$keys[2]]);
        $map[$keys[5]] = 'callback';
        if ($compact) { $map[$extra] = 'new'; }
        return true;
    });
    var_dump(++$map[$keys[5]]);
    restore_error_handler();
    var_dump($map[$keys[5]], $map[$extra] ?? null, count($map));
}
warning_bucket_offsets(false);
warning_bucket_offsets(true);
