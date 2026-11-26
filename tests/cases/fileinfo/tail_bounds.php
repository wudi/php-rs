<?php
$magic = tempnam(sys_get_temp_dir(), 'finfo-tail-rules');
$file = tempnam(sys_get_temp_dir(), 'finfo-tail-data');
try {
    file_put_contents($magic, "-32 string T whole\n-3 string END suffix\n-40 byte x beyond\n0 string T front\n");
    $detector = new finfo(FILEINFO_CONTINUE | FILEINFO_RAW, $magic);
    foreach ([0, 1, 2, 3, 31, 32, 33] as $size) {
        $bytes = str_repeat('T', $size);
        if ($size >= 3) $bytes = substr($bytes, 0, -3) . 'END';
        file_put_contents($file, $bytes);
        echo "$size:";
        var_dump($detector->file($file));
        var_dump($detector->buffer($bytes));
    }
} finally {
    unlink($magic);
    unlink($file);
}
