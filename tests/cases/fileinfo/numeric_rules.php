<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-numeric');
try {
    foreach ([
        ['byte', 'C', '<0', [0x7f, 0x80, 0xff]],
        ['ubyte', 'C', '>127', [0x7f, 0x80, 0xff]],
        ['beshort', 'n', '=-32768', [0x7fff, 0x8000, 0xffff]],
        ['lelong', 'V', '<0', [0x7fffffff, 0x80000000, 0xffffffff]],
        ['bequad', 'J', '<0', [PHP_INT_MIN, -1, PHP_INT_MAX]],
        ['ubequad', 'J', '>0x7fffffffffffffff', [PHP_INT_MIN, -1, PHP_INT_MAX]],
        ['byte', 'C', '&3', [0, 1, 3, 7]],
        ['byte', 'C', '^3', [0, 1, 3, 7]],
        ['ubyte+1', 'C', '=0', [0, 254, 255]],
        ['beshort&255', 'n', '=52', [0x1234, 0x0034, 0x3400]],
        ['melong', 'N', '=0x02010403', [0x01020304, 0x02010403]],
        ['befloat+2', 'G', '=3', [0.0, 1.0, 3.0, NAN]],
        ['ledouble*2', 'e', '=6', [0.0, 3.0, 6.0, INF]],
        ['befloat', 'G', '!0', [-0.0, 0.0, 1.0, NAN, INF, -INF]],
        ['ledouble', 'e', '>0', [-0.0, 0.0, 1.0, NAN, INF, -INF]],
    ] as [$type, $format, $comparison, $samples]) {
        file_put_contents($magic, "0 $type $comparison matched\n");
        $detector = new finfo(FILEINFO_NONE, $magic);
        foreach ($samples as $sample) {
            var_dump($detector->buffer(pack($format, $sample) . "\0\0"));
        }
    }
} finally {
    unlink($magic);
}
