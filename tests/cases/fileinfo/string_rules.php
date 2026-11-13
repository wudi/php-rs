<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-string');
try {
    foreach ([
        ['string/c', 'Abc', ['ABC', 'abc']],
        ['string/C', 'ABC', ['abc', 'Abc']],
        ['string/W', 'a\\ b', ["a\t  b", 'ab', 'a' . str_repeat(' ', 2050) . 'b']],
        ['string/w', 'a\\ b', ['ab', 'a b']],
        ['string/f', 'abc', ['abc', 'abc!', "abc\t"]],
        ['string', 'a\\000b', ["a\0b", "a\0c"]],
        ['search/4/f', 'abc', ['xxxabc ', 'xxxxabc ', 'abc!']],
        ['search/4', 'abc', ['xxxabc ', 'xxxxabc ', 'xxxxxabc ']],
        ['search/2', '<z', ['aaa', 'zzz']],
    ] as [$type, $pattern, $samples]) {
        file_put_contents($magic, "0 $type $pattern matched\n!:mime application/x-matched\n");
        $detector = new finfo(FILEINFO_MIME_TYPE, $magic);
        foreach ($samples as $sample) {
            var_dump($detector->buffer($sample));
        }
    }
} finally {
    unlink($magic);
}
