<?php
$a = tempnam(sys_get_temp_dir(), 'magic-first');
$b = tempnam(sys_get_temp_dir(), 'magic-second');
try {
    file_put_contents($a, "0 string/b SAMPLE first\n");
    file_put_contents($b, "0 string/b SAMPLE second\n");
    foreach ([null, $a, "$a:$b", "$b:$a", ":$a", "$a::$b", ''] as $paths) {
        putenv($paths === null ? 'MAGIC' : "MAGIC=$paths");
        $detector = @finfo_open(FILEINFO_NONE);
        var_dump($detector === false ? false : finfo_buffer($detector, "SAMPLE\0x"));
    }
    putenv("MAGIC=$b");
    var_dump((new finfo(FILEINFO_NONE, $a))->buffer("SAMPLE\0x"));
} finally {
    putenv('MAGIC');
    unlink($a);
    unlink($b);
}
