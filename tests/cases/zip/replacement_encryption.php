<?php
// requires: zip
$base = sys_get_temp_dir() . '/php-rs-zip-replacement-' . getmypid();
$file = "$base.zip";
$src = "$base.txt";
file_put_contents($src, 'replacement');
foreach ([ZipArchive::EM_TRAD_PKWARE, ZipArchive::EM_AES_256] as $method) {
    if (!ZipArchive::isEncryptionMethodSupported($method)) continue;
    $z = new ZipArchive;
    $z->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE);
    foreach (['string', 'file', 'index', 'before', 'after', 'kept'] as $name) {
        $z->addFromString($name, 'original');
        $z->setEncryptionName($name, $method, 'key');
    }
    $z->close();

    $z->open($file);
    $z->addFromString('string', 'replacement');
    $z->addFile($src, 'file');
    $z->replaceFile($src, 2);
    // Explicit encryption applies whether chosen before or after replacement.
    $z->setEncryptionName('before', $method, 'key');
    $z->addFromString('before', 'replacement');
    $z->addFromString('after', 'replacement');
    $z->setEncryptionName('after', $method, 'key');
    var_dump($z->close());

    $z = new ZipArchive;
    $z->open($file);
    for ($i = 0; $i < 6; $i++) {
        var_dump($z->statIndex($i)['encryption_method'], $z->getFromIndex($i));
    }
    $z->setPassword('key');
    foreach (['before', 'after', 'kept'] as $name) var_dump($z->getFromName($name));
    $z->addFromString('kept', 'another');
    var_dump($z->close());
    $z = new ZipArchive;
    $z->open($file);
    var_dump($z->statName('kept')['encryption_method'], $z->getFromName('kept'));
    $z->close();
}
unlink($file);
unlink($src);
