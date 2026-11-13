<?php
$path = tempnam(sys_get_temp_dir(), 'magic-lines');
try {
    foreach ([
        "# comment\n0 string/b SAMPLE valid\n!:mime application/x-sample\n",
        "!:mime application/x-sample\n0 string/b SAMPLE valid\n",
        "0 string/b SAMPLE valid\n!:unknown value\n",
        "0 string/b SAMPLE valid\n!:mime",
        "0 string/b SAMPLE valid\n>0 byte x continuation",
        "# comment\0ignored\n0 string/b SAMPLE valid",
    ] as $data) {
        file_put_contents($path, $data);
        set_error_handler(function ($level, $message) use ($path) {
            echo $level, ' ', str_replace($path, '<magic>', $message), "\n";
        });
        try {
            $detector = finfo_open(FILEINFO_MIME_TYPE, $path);
            var_dump($detector === false ? false : finfo_buffer($detector, "SAMPLE\0x"));
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($path);
}
