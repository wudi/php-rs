<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-header-errors');
try {
    file_put_contents($magic, "0 string HEAD fallback\n");
    foreach ([
        str_repeat("\0", 432),
        pack('V4', 0xf11e041c, 18, 0, 0) . str_repeat("\0", 416),
        pack('V4', 0xf11e041c, 19, 0, 0) . str_repeat("\0", 417),
        pack('V4', 0xf11e041c, 19, 1, 0) . str_repeat("\0", 416),
    ] as $bytes) {
        file_put_contents($magic . '.mgc', $bytes);
        set_error_handler(function ($severity, $message) use ($magic) {
            echo $severity, ' ', str_replace($magic, '<magic>', $message), "\n";
        });
        try {
            var_dump((new finfo(FILEINFO_NONE, $magic))->buffer("HEAD\0"));
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($magic . '.mgc');
    unlink($magic);
}
