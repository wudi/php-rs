<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-diagnostics');
try {
    foreach ([
        ["0 befloat &1 invalid\n", pack('G', 1.5) . "\0"],
        ["0 bedouble ^1 invalid\n", pack('E', 1.5) . "\0"],
        ["0 string/b HEAD root\n>4 use absent\n", "HEAD\0\0"],
        ["0 string/b HEAD root\n>4 use ^\n", "HEAD\0\0"],
        ["0 byte =-1 signed\n", "\xff\0"],
        ["0 ubyte >127 unsigned\n", "\xff\0"],
    ] as [$rules, $sample]) {
        file_put_contents($magic, $rules);
        $detector = finfo_open(FILEINFO_NONE, $magic);
        var_dump($detector === false ? false : finfo_buffer($detector, $sample));
    }
} finally {
    unlink($magic);
}
