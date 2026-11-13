<?php
$path = tempnam(sys_get_temp_dir(), 'finfo-offset-syntax');
try {
    foreach (['&0', '&(0.b)', '(0.z)', '(0.b-', '(0.b+(2)', '(0.b', '(none)', 'none'] as $offset) {
        file_put_contents($path, "$offset string/b HEAD matched\n");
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
