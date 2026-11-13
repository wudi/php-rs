<?php
$path = tempnam(sys_get_temp_dir(), 'finfo-rule-body');
try {
    foreach ([
        ["0 dC >1 greater\n", "\x02\0"],
        ["0 u1 <2 less\n", "\x01\0"],
        ["0 d2 &=3 bit-mask\n", pack('s', 3)],
        ["0 uI ==4 equal\n", pack('l', 4)],
        ["0 dL ^=7 xor-mask\n", pack('l', 3)],
        ["0 dQ !9 different\n", pack('q', 1)],
        ["0 u 3 unsigned-long\n", pack('l', 3)],
        ["0 s ABC string-alias\n", "ABC\0"],
        ["0 string x unconditional\n", "\0\0"],
        ["0 string xyz literal-x\n", "xyz\0"],
        ["0 string ABC root\n>3 byte =0 \\b-suffix\n", "ABC\0"],
        ["0 string ABC root\n>3 byte =0 \x08-suffix\n", "ABC\0"],
        ["0 string ABC " . str_repeat('a', 64) . "\n", "ABC\0"],
        ["0 d12 =1 invalid-type\n", "\x01\0"],
        ["0 string ABC root\n>0 name child\n", "ABC\0"],
        [">0 byte x orphan\n", "ABC\0"],
        ["0 string ABC root\n>>>0 byte x skipped-level\n", "ABC\0"],
        ["0 string ABC root\n>0 elif byte x orphan-elif\n", "ABC\0"],
        ["0 string ABC root\n>0 if byte =0 first\n>0 if byte x duplicate-if\n", "ABC\0"],
        ["0 string ABC root\n" . str_repeat(">0 byte x child\n", 11), "ABC\0"],
        ["0 byte =65 letter=%c\n", "A\0"],
        ["0 short x invalid=%c\n", "\0\0"],
        ["0 byte x missing=%\n", "\0\0"],
        ["0 byte x invalid=%ld\n", "\0\0"],
        ["0 byte x too-wide=%1025d\n", "\0\0"],
        ["0 byte x too-many=%d:%d\n", "\0\0"],
        ["0 default x invalid=%s\n", "\0\0"],
        ["0 lequad =4 number=%lld\n", pack('P', 4)],
        ["0 lequad x invalid=%d\n", pack('P', 4)],
        ["0 befloat =1.5 number=%.2f\n", pack('G', 1.5)],
        ["0 string ABC value=%.2s\n", "ABC\0"],
    ] as [$rules, $sample]) {
        file_put_contents($path, $rules);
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
