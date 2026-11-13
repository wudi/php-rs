<?php
$first = tempnam(sys_get_temp_dir(), 'fileinfo-first');
$second = tempnam(sys_get_temp_dir(), 'fileinfo-second');
try {
    file_put_contents($first, "0 string/b HEAD first\n0 string/b WRAP\n>4 indirect x nested: \n");
    file_put_contents($second, "0 string/b HEAD second\n");
    putenv("MAGIC=$first" . PATH_SEPARATOR . $second);
    foreach ([FILEINFO_NONE, FILEINFO_CONTINUE, FILEINFO_CONTINUE | FILEINFO_RAW] as $flags) {
        $detector = @finfo_open($flags);
        foreach (["HEAD\0x", "WRAPHEAD\0x", "WRAPMISS\0x", "MISS\0x"] as $sample) {
            var_dump(finfo_buffer($detector, $sample));
        }
    }
} finally {
    putenv('MAGIC');
    unlink($first);
    unlink($second);
}
