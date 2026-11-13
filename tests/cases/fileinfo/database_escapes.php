<?php
$path = tempnam(sys_get_temp_dir(), 'finfo-escapes');
try {
    foreach ([
        ['a\\ b', "a b"],
        ['a\\tb', "a\tb"],
        ['a\\x4Z', "a\x04Z"],
        ['a\\xZ', "axZ"],
        ['a\\1019', "aA9"],
        ['a\\777b', "a\xffb"],
        ['a\\000b', "a\0b"],
        ['\\!abc', '!abc'],
        [str_repeat('A', 127), str_repeat('A', 127)],
        [str_repeat('A', 128), str_repeat('A', 128)],
    ] as [$token, $bytes]) {
        file_put_contents($path, "0 string/b $token matched\n");
        $detector = @finfo_open(FILEINFO_NONE, $path);
        var_dump($detector === false ? false : finfo_buffer($detector, $bytes . "\0x"));
    }
} finally {
    unlink($path);
}
