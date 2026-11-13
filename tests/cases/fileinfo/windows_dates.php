<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-date');
try {
    file_put_contents($magic, "0 leqwdate x timestamp %s\n");
    $detector = new finfo(FILEINFO_NONE, $magic);
    foreach ([
        0, -10000000, 116444736000000000, 125962560000000000,
        125963424000000000, 132223104000000000, PHP_INT_MAX,
    ] as $ticks) {
        var_dump($detector->buffer(pack('P', $ticks)));
    }
} finally {
    unlink($magic);
}
