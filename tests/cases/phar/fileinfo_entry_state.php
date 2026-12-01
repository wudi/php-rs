<?php
// requires: phar zlib

$directory = realpath(sys_get_temp_dir()) . '/php-rs-phar-' . bin2hex(random_bytes(8));
mkdir($directory);
$path = "$directory/entries.zip";
$base = "phar://$path";
try {
    $archive = new PharData($path);
    $archive['virtual/file.txt'] = 'payload';
    $archive->addEmptyDir('explicit');

    $file = new PharFileInfo("$base/virtual/file.txt");
    var_dump($file->isCRCChecked(), $file->getCRC32() === crc32('payload'));
    var_dump($file->compress(Phar::GZ), $file->isCompressed(Phar::GZ));
    var_dump($file->getContent(), $file->decompress(), $file->isCompressed());
    foreach (['virtual', 'explicit'] as $name) {
        $info = new PharFileInfo("$base/$name");
        try {
            $info->getCRC32();
        } catch (BadMethodCallException $error) {
            echo $error->getMessage(), "\n";
        }
    }

    $virtual = $archive['virtual'];
    foreach (['setMetadata', 'delMetadata'] as $method) {
        try {
            $virtual->$method(...($method === 'setMetadata' ? ['ignored'] : []));
        } catch (BadMethodCallException $error) {
            echo $error->getMessage(), "\n";
        }
    }
    $explicit = $archive['explicit'];
    $explicit->setMetadata(['state' => 'stored']);
    var_dump($explicit->hasMetadata(), $explicit->getMetadata());
    var_dump($explicit->delMetadata(), $explicit->hasMetadata(), $explicit->delMetadata());

    try {
        new PharFileInfo("$base/missing");
    } catch (RuntimeException $error) {
        echo str_replace($path, '<archive>', $error->getMessage()), "\n";
    }
} finally {
    unset($archive);
    unlink($path);
    rmdir($directory);
}
