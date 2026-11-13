<?php
$path = tempnam(sys_get_temp_dir(), 'finfo-numbers');
try {
    foreach ([
        ['byte', '0377Ub', "\xff\0"],
        ['byte', '-1H', "\xff\0"],
        ['beshort', '0x1234uS', "\x12\x34"],
        ['lelong', '0x12345678UL', pack('V', 0x12345678)],
        ['bequad', '0x8000000000000000', pack('J', PHP_INT_MIN)],
        ['befloat', '0x1.8p+0', pack('G', 1.5)],
        ['ledouble', '-1.25e2', pack('e', -125.0)],
        ['byte', '256', "\0\0"],
        ['byte', 'unknown', "\0\0"],
    ] as [$type, $value, $sample]) {
        file_put_contents($path, "0 $type =$value matched\n");
        set_error_handler(function ($severity, $message) use ($path) {
            echo $severity, ' ', str_replace($path, '<magic>', $message), "\n";
        });
        try {
            $detector = finfo_open(FILEINFO_NONE, $path);
            var_dump($detector === false ? false : finfo_buffer($detector, $sample));
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($path);
}
