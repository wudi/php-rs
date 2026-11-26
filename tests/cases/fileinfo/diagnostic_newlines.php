<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-diagnostic-newlines');
try {
    foreach (['search/0', 'string/s', 'regex/W'] as $type) {
        file_put_contents($magic, "0 $type ABC matched\n");
        set_error_handler(function ($severity, $message) use ($magic) {
            echo $severity, ' ', bin2hex(str_replace($magic, '<magic>', $message)), "\n";
        });
        try {
            var_dump(finfo_open(FILEINFO_NONE, $magic));
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($magic);
}
