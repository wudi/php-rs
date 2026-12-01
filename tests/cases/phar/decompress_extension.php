<?php
// requires: phar zlib

$directory = realpath(sys_get_temp_dir()) . '/php-rs-phar-' . bin2hex(random_bytes(8));
mkdir($directory);
try {
    $archive = new PharData("$directory/archive.tar");
    $archive['item.txt'] = 'payload';
    $compressed = $archive->compress(Phar::GZ, 'copy.tar.gz');
    $uncompressed = $compressed->decompress('output.tar');
    var_dump(basename($compressed->getPath()), basename($uncompressed->getPath()));
    var_dump($uncompressed->isCompressed(), $uncompressed['item.txt']->getContent());

    $zip = new PharData("$directory/archive.zip");
    $zip['item.txt'] = 'payload';
    try {
        $zip->decompress();
    } catch (UnexpectedValueException $error) {
        echo $error->getMessage(), "\n";
    }
} finally {
    unset($archive, $compressed, $uncompressed, $zip);
    foreach (glob("$directory/*") as $path) {
        unlink($path);
    }
    rmdir($directory);
}
