<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-format-limits');
try {
    foreach ([
        ['byte x padded=%1023d', "\x03\0"],
        ['byte x padded=%1024d', "\x03\0"],
        ['string/b x padded=%1023s', "ABC\0"],
        ['string/b x padded=%1024s', "ABC\0"],
        ['byte x empty=%c', "\0\0"],
        ["byte x empty=%c\n>1 byte x tail=%d", "\0\x03\0"],
    ] as [$rule, $data]) {
        file_put_contents($magic, "0 $rule\n");
        $detector = finfo_open(FILEINFO_RAW, $magic);
        $result = $detector === false ? false : $detector->buffer($data);
        var_dump($result === false ? false : [strlen($result), hash('sha256', $result)]);
    }
} finally {
    unlink($magic);
}
