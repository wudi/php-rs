<?php
$path = tempnam(sys_get_temp_dir(), 'finfo-modifiers');
try {
    foreach ([
        ['string/b/c', 'ab', "Ab\0"],
        ['search/4/8/b', 'abc', "xxxxxabc\0"],
        ['search/0', 'abc', "abc\0"],
        ['regex/2/l/b', 'abc', "one\nabc\nthree\0"],
        ['pstring/HJ', 'abc', "\0\x05abc"],
        ['byte~&0xf0UL', '0xef', "\x10\0"],
        ['string/s', 'abc', "abc\0"],
        ['regex/4/W', 'abc', "abc\0"],
        ['bestring16/c', 'abc', "\0a\0b\0c"],
        ['string/H', 'abc', "abc\0"],
        ['string+', 'abc', "abc\0"],
    ] as [$type, $operand, $bytes]) {
        file_put_contents($path, "0 $type $operand matched\n");
        set_error_handler(function ($severity, $message) use ($path) {
            echo $severity, ' ', str_replace($path, '<magic>', rtrim($message, "\n")), "\n";
        });
        try {
            $detector = finfo_open(FILEINFO_NONE, $path);
            var_dump($detector === false ? false : finfo_buffer($detector, $bytes));
        } finally {
            restore_error_handler();
        }
    }
} finally {
    unlink($path);
}
