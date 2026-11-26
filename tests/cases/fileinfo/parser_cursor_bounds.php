<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-cursor-bounds');
try {
    foreach ([
        '0', '(0', '(0.l', '(0.l)', '(0.l+(', '(0.l+(-', '(0.l+(-1)', '(0.l+(-1))',
        '-0x0', '0x', '+', '&0',
    ] as $offset) {
        file_put_contents($magic, "$offset byte =65 matched\n");
        set_error_handler(function ($severity, $message) use ($magic) {
            echo $severity, ' ', str_replace($magic, '<magic>', rtrim($message, "\n")), "\n";
        });
        try {
            $detector = finfo_open(FILEINFO_NONE, $magic);
            var_dump($detector === false ? false : $detector->buffer("A\0\0\0"));
        } finally {
            restore_error_handler();
        }
    }
    foreach ([
        'quad =12ULH trailing', 'quad =18446744073709551616 overflow',
        'double =1e999 overflow', 'double =1e-999 underflow',
        'string/ value', 'string/c/ value', 'search/0 ABC zero-range',
        'string AB\\ trailing', 'string AB\\x trailing',
    ] as $body) {
        file_put_contents($magic, "0 $body\n");
        set_error_handler(function ($severity, $message) use ($magic) {
            echo $severity, ' ', str_replace($magic, '<magic>', rtrim($message, "\n")), "\n";
        });
        try {
            $detector = finfo_open(FILEINFO_NONE, $magic);
            var_dump($detector === false ? false : $detector->buffer("ABC\0\0\0\0\0"));
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($magic);
}
