<?php
$path = tempnam(sys_get_temp_dir(), 'finfo-strength');
try {
    foreach (['+ 0x20', '- 010', '* 3', '/ 2', '/ 0', '+ 256', '= 1', '+ 2bad'] as $strength) {
        file_put_contents($path, "0 string/b HEAD first\n!:strength $strength\n0 string/b HEAD second\n");
        set_error_handler(function ($severity, $message) use ($path) {
            echo $severity, ' ', str_replace($path, '<magic>', $message), "\n";
        });
        try {
            $detector = finfo_open(FILEINFO_NONE, $path);
            var_dump($detector === false ? false : finfo_buffer($detector, "HEAD\0x"));
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($path);
}
