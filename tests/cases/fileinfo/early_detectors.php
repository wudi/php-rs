<?php
function tarHeader(string $signature): string
{
    $header = str_pad("sample\0", 512, "\0");
    $header = substr_replace($header, str_repeat(' ', 8), 148, 8);
    $header = substr_replace($header, $signature, 257, strlen($signature));
    $sum = array_sum(unpack('C*', $header));
    return substr_replace($header, sprintf("%06o\0 ", $sum), 148, 8);
}

foreach ([
    "{}\n", "{\"value\":1}\n{\"value\":2}\n",
    "name,city,country\nAlice,Paris,France\n", "name,city,country\nAlice,Montréal,Canada\n",
    pack('V', 4) . "ABCD" . pack('V2', 4, 0xffffffff),
    tarHeader(''), tarHeader("ustar\0"), tarHeader("ustar  \0"),
] as $sample) {
    foreach ([
        FILEINFO_NONE, FILEINFO_MIME, FILEINFO_MIME_TYPE,
        FILEINFO_MIME_ENCODING, FILEINFO_EXTENSION,
        FILEINFO_MIME_TYPE | FILEINFO_CONTINUE,
    ] as $flags) {
        var_dump((new finfo($flags))->buffer($sample));
    }
}

foreach (['', 'x', "\0\1\0\2"] as $sample) {
    foreach ([FILEINFO_NONE, FILEINFO_MIME, FILEINFO_MIME_ENCODING, FILEINFO_EXTENSION] as $flags) {
        var_dump((new finfo($flags))->buffer($sample));
    }
}

foreach ([
    ["{}\n", 0x400000], // MAGIC_NO_CHECK_JSON
    ["a,b,c\n1,2,3\n", 0x80000], // MAGIC_NO_CHECK_CSV
    [tarHeader("ustar\0"), 0x2000], // MAGIC_NO_CHECK_TAR
    [pack('V', 4) . "ABCD" . pack('V2', 4, 0xffffffff), 0x800000], // MAGIC_NO_CHECK_SIMH
] as [$sample, $skip]) {
    var_dump((new finfo(FILEINFO_MIME | $skip))->buffer($sample));
}

foreach ([
    ["hello world\n", 0x20000], // MAGIC_NO_CHECK_TEXT
    [tarHeader("ustar\0"), 0x2000 | 0x4000], // MAGIC_NO_CHECK_TAR and MAGIC_NO_CHECK_SOFT
] as [$sample, $skip]) {
    var_dump((new finfo(FILEINFO_MIME | $skip))->buffer($sample));
}
