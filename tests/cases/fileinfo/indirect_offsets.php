<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-offset');
try {
    foreach ([
        ['(0.b+3)', "\x0d"],
        ['(0,b+20)', "\xfc"],
        ['(0.S)', pack('n', 16)],
        ['(0.l+(8))', pack('V', 8)],
        ['(0.L/0)', pack('N', 16)],
        ['(0.L*(8))', pack('N', 0xfffffffe)],
        ['(0.L+(200))', pack('N', 16)],
        ['(0.Q)', pack('J', 16)],
        ['(0.I)', pack('N', 16)],
        ['(0.o)', '20'],
        ['(0.o+(8))', '10'],
    ] as [$offset, $header]) {
        file_put_contents($magic, "$offset string MATCH recognized\n");
        $detector = new finfo(FILEINFO_NONE, $magic);
        $data = str_pad($header, 8, "\0") . str_pad(pack('N', 0xfffffffe), 8, "\0") . 'MATCH';
        if ($offset === '(0.l+(8))') {
            $data = substr_replace($data, pack('V', 8), 8, 4);
        }
        var_dump($detector->buffer($data));
    }
    file_put_contents($magic, "0 string/b HEAD header\n>(4.b+8) string MATCH continuation\n");
    $detector = new finfo(FILEINFO_NONE, $magic);
    var_dump($detector->buffer("HEAD\x01\0\0\0\0MATCH"));
} finally {
    unlink($magic);
}
