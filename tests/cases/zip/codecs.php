<?php
// requires: zip
// Each payload is checked independently of the compressed size and random salt.
$file = sys_get_temp_dir() . '/php-rs-codecs-' . getmypid() . '.zip';
$zip = new ZipArchive;
var_dump($zip->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE));
$entries = [];
foreach ([0, 8, 12, 14, 93, 95] as $method) {
    if (!ZipArchive::isCompressionMethodSupported($method)) continue;
    foreach ([0, 1, 257, 258, 259] as $encryption) {
        if (!ZipArchive::isEncryptionMethodSupported($encryption)) continue;
        $name = "data/$method-$encryption";
        $bytes = str_repeat("abc\0$name\xff", 47);
        $entries[$name] = [$method, $encryption, $bytes];
        $zip->addFromString($name, $bytes);
        $zip->setCompressionName($name, $method, 2);
        if ($encryption) $zip->setEncryptionName($name, $encryption, 'secret');
    }
}
var_dump($zip->close(), $zip->open($file));
var_dump($zip->getFromName('data/8-259'), $zip->status === ZipArchive::ER_NOPASSWD);
$zip->setPassword('wrong');
var_dump($zip->getFromName('data/8-259'), $zip->status === ZipArchive::ER_WRONGPASSWD);
// A directory-only update must preserve encrypted data without a password.
$raw = $zip->getFromName('data/8-259', 512, ZipArchive::FL_ENCRYPTED);
$zip->setArchiveComment('unchanged payloads');
$zip->setCommentName('data/8-259', 'encrypted');
var_dump($zip->close(), $zip->open($file, ZipArchive::RDONLY));
var_dump($zip->getArchiveComment(), $zip->getCommentName('data/8-259'));
var_dump(is_string($raw) && $raw === $zip->getFromName('data/8-259', 512, ZipArchive::FL_ENCRYPTED));
$zip->setPassword('secret');
foreach ($entries as $name => [$method, $encryption, $bytes]) {
    $stat = $zip->statName($name);
    if ($stat['comp_method'] !== $method || $stat['encryption_method'] !== $encryption ||
        $stat['crc'] !== crc32($bytes) || $zip->getFromName($name) !== $bytes) echo "failed $name\n";
}
$ctx = stream_context_create(['zip' => ['password' => 'secret']]);
var_dump(file_get_contents("zip://$file#data/8-259", false, $ctx) === $entries['data/8-259'][2]);
var_dump($zip->close());
unlink($file);
