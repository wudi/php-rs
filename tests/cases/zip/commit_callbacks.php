<?php
// requires: zip
$file = sys_get_temp_dir() . '/php-rs-commit-' . getmypid() . '.zip';
$zip = new ZipArchive;
$zip->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE);
$zip->addFromString('a', 'previous');
$progress = [];
$cancel = 0;
// The final callback runs after the rename, even for a rate of 1.0.
$zip->registerProgressCallback(1.0, function ($rate) use (&$progress, $file) {
    $progress[] = [$rate, is_file($file)];
});
$zip->registerCancelCallback(function () use (&$cancel) {
    return ++$cancel === 3 ? 1 : 0;
});
var_dump($zip->close(), $progress, $cancel);

$before = file_get_contents($file);
$zip->open($file);
$zip->addFromString('b', 'new');
$zip->registerCancelCallback(function () { return 1; });
var_dump(@$zip->close(), $zip->status, $zip->getStatusString());
var_dump(file_get_contents($file) === $before);

$zip->open($file);
$zip->addFromString('c', 'new');
$zip->setEncryptionName('c', ZipArchive::EM_AES_256);
var_dump(@$zip->close(), $zip->status, $zip->getStatusString());
var_dump(file_get_contents($file) === $before);
unlink($file);
