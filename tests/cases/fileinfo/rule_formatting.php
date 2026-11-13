<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-format');
try {
    foreach ([
        ['ledate', 'V', [0, 1, 86400, 0x7fffffff, 0xffffffff]],
        ['leldate', 'V', [0, 1, 86400, 0x7fffffff, 0xffffffff]],
        ['leqdate', 'P', [-1, 0, 86400, 253402300799, PHP_INT_MAX, PHP_INT_MIN]],
        ['lemsdosdate', 'v', [0, 33, 0x5021, 0xffff]],
        ['lemsdostime', 'v', [0, 1, 0x6000, 0xbf7d, 0xffff]],
    ] as [$type, $format, $values]) {
        file_put_contents($magic, "0 $type x value %s\n");
        $detector = new finfo(FILEINFO_NONE, $magic);
        foreach ($values as $value) {
            var_dump($detector->buffer(pack($format, $value)));
        }
    }

    file_put_contents($magic, "0 string/b x value %s\n");
    foreach (["\x01abc\t\x1b", "\x01abc\x85\xff", "abc\0def", "\x01" . str_repeat("\x07", 126)] as $sample) {
        foreach ([FILEINFO_NONE, FILEINFO_RAW] as $flags) {
            var_dump((new finfo($flags, $magic))->buffer($sample));
        }
    }

    foreach ([
        ['byte x signed=%d', "\xff\0"],
        ['ubyte x unsigned=%03u', "\xff\0"],
        ['belong x hex=%08x', "\x12\x34\x56\x78"],
        ['lequad x quad=%lld', pack('P', PHP_INT_MIN)],
        ['befloat x float=%g', pack('G', 1.25)],
        ['ledouble x double=%.2f', pack('e', -2.5)],
        ['string/bT x trimmed=[%s]', "  \x01abc  \nignored"],
        ['regex/32/bT [\ ]+ABC[\ ]+ match=[%s]', "\0   ABC   "],
    ] as [$rule, $sample]) {
        file_put_contents($magic, "0 $rule\n");
        var_dump((new finfo(FILEINFO_NONE, $magic))->buffer($sample));
    }
} finally {
    unlink($magic);
}
