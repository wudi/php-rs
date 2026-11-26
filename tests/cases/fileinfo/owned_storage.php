<?php
// Grow named continuation storage, then nest independently owned output buffers.
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-owned');
try {
    $rules = "0 string/b HEAD root\n>4 use deep\n>4 byte =1 restored\n";
    $rules .= "0 string/b WRAP\n>4 indirect x nested: \n0 name deep\n";
    for ($level = 1; $level <= 48; ++$level) {
        $rules .= str_repeat('>', $level) . ($level - 1) . " byte =1 l$level\n";
    }
    file_put_contents($magic, $rules);
    $sample = 'HEAD' . str_repeat("\x01", 48);
    $detector = new finfo(FILEINFO_NONE, $magic);
    foreach ([FILEINFO_NONE, FILEINFO_RAW, FILEINFO_CONTINUE | FILEINFO_RAW] as $flags) {
        $detector->__construct($flags, $magic);
        foreach ([$sample, 'WRAPWRAP' . $sample, "HEAD\x01\0", $sample] as $bytes) {
            var_dump($detector->buffer($bytes));
        }
    }
} finally {
    unlink($magic);
}
