<?php
$magic = tempnam(sys_get_temp_dir(), 'fileinfo-tail-magic');
$file = tempnam(sys_get_temp_dir(), 'fileinfo-tail-data');
try {
    file_put_contents($magic, "-4 string TAIL trailer match\n!:mime application/x-trailer\n");
    $detector = new finfo(FILEINFO_MIME_TYPE, $magic);
    foreach ([32, 7 * 1024 * 1024 + 32] as $size) {
        foreach (['TAIL', 'MISS'] as $suffix) {
            $stream = fopen($file, 'wb');
            fseek($stream, $size - 4);
            fwrite($stream, $suffix);
            fclose($stream);
            var_dump($detector->file($file));
        }
    }
    var_dump($detector->buffer("sampleTAIL"));
    file_put_contents($magic, "-8 string HEAD header\n>4 string TAIL tail\n0 string/b ROOT root\n>&-2 string OT rewind\n");
    $detector = new finfo(FILEINFO_NONE, $magic);
    file_put_contents($file, "prefixHEADTAIL");
    var_dump($detector->file($file));
    var_dump($detector->buffer("ROOT\0x"));
} finally {
    unlink($magic);
    unlink($file);
}
