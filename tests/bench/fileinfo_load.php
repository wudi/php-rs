<?php
// iters: 500; parse, sort and own a custom text database.
$path = tempnam(sys_get_temp_dir(), 'fileinfo-load-bench');
try {
    $rules = '';
    for ($i = 0; $i < 32; ++$i) {
        $rules .= "0 string/b ITEM$i item-$i\n";
    }
    file_put_contents($path, $rules);
    $n = 500;
    $start = hrtime(true);
    for ($i = 0; $i < $n; ++$i) {
        $detector = new finfo(FILEINFO_NONE, $path);
    }
    $elapsed = hrtime(true) - $start;
    if ($detector->buffer("ITEM31\x01") !== 'item-31') {
        throw new Exception('loaded rules changed');
    }
    echo $elapsed / $n, "\n";
} finally {
    unlink($path);
}
