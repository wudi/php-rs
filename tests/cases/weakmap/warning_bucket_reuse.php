<?php
function warning_bucket_reuse($mode) {
    echo $mode, "\n";
    $map = new WeakMap;
    $key = new stdClass;
    $other = new stdClass;
    $map[$key] = '!';
    if ($mode !== 'plain') {
        $alias =& $map[$key];
        if ($mode === 'sole-reference') { unset($alias); }
    }
    set_error_handler(function ($errno, $message) use ($map, $key, $other) {
        echo $message, "\n";
        unset($map[$key]);
        $map[$other] = 'new';
        return true;
    });
    var_dump(++$map[$key]);
    restore_error_handler();
    foreach ($map as $value) { var_dump($value); }
    if ($mode === 'shared-reference') { var_dump($alias); }
}
warning_bucket_reuse('plain');
warning_bucket_reuse('sole-reference');
warning_bucket_reuse('shared-reference');
