<?php
$first = tempnam(sys_get_temp_dir(), 'fileinfo-named-first');
$second = tempnam(sys_get_temp_dir(), 'fileinfo-named-second');
try {
    file_put_contents($first, <<<'MAGIC'
0 string/b HEAD root
>4 use ^outer
>6 byte =3 after
0 name outer
>0 beshort =1 little
>2 use ^inner
0 name inner
>0 byte =3 first-inner
0 string/b MISS
>4 use unknown
MAGIC
    );
    file_put_contents($second, "0 name inner\n>0 byte =3 second-inner\n");
    putenv("MAGIC=$first" . PATH_SEPARATOR . $second);
    foreach ([FILEINFO_NONE, FILEINFO_CONTINUE] as $flags) {
        $detector = @finfo_open($flags);
        foreach (["HEAD\x01\x00\x03", "HEAD\x00\x01\x03", "HEAD\x01\x00\x04", "MISS\0x"] as $sample) {
            var_dump(finfo_buffer($detector, $sample));
        }
    }
} finally {
    putenv('MAGIC');
    unlink($first);
    unlink($second);
}
