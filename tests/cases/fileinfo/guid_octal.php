<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-guid-octal');
try {
    $guid = '00112233-4455-6677-8899-aabbccddeeff';
    $sample = pack('LSS', 0x00112233, 0x4455, 0x6677) . hex2bin('8899aabbccddeeff');
    foreach ([
        ["0 guid $guid guid=%s\n", $sample],
        ["0 guid " . strtoupper($guid) . " guid=%s\n", $sample],
        ["0 guid $guid guid=%s\n", str_repeat("\0", 16)],
        ["0 guid 00112233-4455-6677-8899-aabbccddeefz guid=%s\n", $sample],
        ["0 octal 0755 mode=%s\n", "0755\0"],
        ["0 octal 08 mode=%s\n", "08\0"],
    ] as [$rules, $data]) {
        file_put_contents($magic, $rules);
        $finfo = finfo_open(FILEINFO_NONE, $magic);
        var_dump($finfo === false ? false : finfo_buffer($finfo, $data));
    }
} finally {
    unlink($magic);
}
