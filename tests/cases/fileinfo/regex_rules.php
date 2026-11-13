<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-regex');
try {
    foreach ([
        ['regex/64/b', 'a~b', ["a~b\001", "a~x\001"]],
        ['regex/64/b', 'a\\000b', ["xxa\0b", "xxa\0c"]],
        ['regex/64/b', 'a\\Kb', ["zzab\0", "zzac\0"]],
        ['regex/64/b', '(a)(b)', ["zzab\0", "zzac\0"]],
        ['regex/64/b', '!abc', ["zzz\0", "abc\0"]],
    ] as [$type, $pattern, $samples]) {
        file_put_contents($magic, "0 $type $pattern match=[%s]\n");
        $detector = new finfo(FILEINFO_NONE, $magic);
        foreach ($samples as $sample) {
            var_dump($detector->buffer($sample));
        }
    }
} finally {
    unlink($magic);
}
