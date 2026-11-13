<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-text');
try {
    foreach (['sample text', 'sample text executable', 'sample description'] as $description) {
        file_put_contents($magic, "0 string/t abc $description\n!:mime text/x-sample\n!:ext sample\n");
        foreach (["abc\n", "abc\0\0\0", "\xff\xfea\0b\0c\0\n\0", "a\0\0\0", "+/v8-abc\n"] as $sample) {
            foreach ([FILEINFO_NONE, FILEINFO_MIME, FILEINFO_EXTENSION, FILEINFO_CONTINUE | FILEINFO_MIME] as $flags) {
                var_dump((new finfo($flags, $magic))->buffer($sample));
            }
        }
    }
} finally {
    unlink($magic);
}
