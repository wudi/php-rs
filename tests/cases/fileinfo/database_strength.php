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
    foreach ([
        "1 string/b HEAD alpha\n1 string/b HEAD zulu\n",
        "1 string/b HEAD root\n>5 byte x first-child\n1 string/b HEAD root\n>5 byte x second-child\n",
        "0 regex/64/b H[EA]AD binary-class\n0 regex/64/b HEAD binary-literal\n",
        "0 search/100/t HEAD text-search\n0 regex/t ^H.A{1}D text-regex\n",
        "0 default x first-default\n0 default x second-default\n",
    ] as $index => $rules) {
        file_put_contents($path, $rules);
        set_error_handler(function ($severity, $message) use ($path) {
            echo $severity, ' ', str_replace($path, '<magic>', $message), "\n";
        });
        try {
            foreach ([FILEINFO_NONE, FILEINFO_CONTINUE] as $flags) {
                $detector = finfo_open($flags, $path);
                var_dump($detector === false ? false : finfo_buffer($detector, $index === 3 ? "HEAD!\n" : "xHEAD!\0"));
            }
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($path);
}
