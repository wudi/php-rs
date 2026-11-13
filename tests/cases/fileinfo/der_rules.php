<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-der');
try {
    foreach ([
        ['int1=2a', "\x02\x01\x2a\0"],
        ['int2=2a', "\x02\x01\x2a\0"],
        ['utf8_str=x', "\x0c\x03hey\0"],
        ['ia5_str3=abc', "\x16\x81\x03abc"],
        ['utc_time=x', "\x17\x0d260101123456Z\0"],
        ['seq', "\x30\x82\x01"],
        ['date1=2a', "\x1f\x01\x2a\0"],
        ['0xf80=2a', "\x1f\x80\x01\x2a\0"],
    ] as [$pattern, $input]) {
        file_put_contents($magic, "0 der $pattern recognized %s\n");
        $detector = new finfo(FILEINFO_NONE, $magic);
        var_dump($detector->buffer($input));
    }
    file_put_contents($magic, "0 der seq container\n>&0 der int1=x child %s\n");
    $detector = new finfo(FILEINFO_NONE, $magic);
    var_dump($detector->buffer("\x30\x04\x02\x01\x2a\0\0"));
} finally {
    unlink($magic);
}
