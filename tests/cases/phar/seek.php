<?php
// requires: Phar
$temp = tempnam(sys_get_temp_dir(), 'phar-seek-');
unlink($temp);
$path = $temp . '.tar';
try {
    $archive = new PharData($path);
    $archive->addFromString('numbers', '0123456789');
    $stream = fopen('phar://' . $path . '/numbers', 'rb');
    var_dump(fread($stream, 3), ftell($stream));
    var_dump(fseek($stream, -11, SEEK_END), ftell($stream), fread($stream, 2));
    var_dump(fseek($stream, PHP_INT_MAX, SEEK_END), ftell($stream), fread($stream, 1));
    var_dump(fseek($stream, -2, SEEK_END), ftell($stream), fread($stream, 2));
    fclose($stream);
} finally {
    unlink($path);
}
