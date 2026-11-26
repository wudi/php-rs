<?php
// Search ranges are relative to the active tail buffer, not the front window.
$magic = tempnam(sys_get_temp_dir(), 'finfo-view-magic');
$file = tempnam(sys_get_temp_dir(), 'finfo-view-data');
try {
    file_put_contents($magic, "-10 regex/16/b ABC regex=[%s]\n-10 search/16/b ABC search=[%s]\n");
    $detector = new finfo(FILEINFO_CONTINUE | FILEINFO_RAW, $magic);
    foreach ([32, 7 * 1024 * 1024 + 32] as $size) {
        $stream = fopen($file, 'wb');
        fseek($stream, $size - 10);
        fwrite($stream, "xxABCTAIL\x01");
        fclose($stream);
        var_dump($detector->file($file));
    }
} finally {
    unlink($magic);
    unlink($file);
}
