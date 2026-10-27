<?php
// addFile / replaceFile / getArchiveIndex-ish helpers, comments, encryption
// setters with no password, cancel/progress callback registration
$d = sys_get_temp_dir() . '/php-rs-zip-addfile';
@mkdir($d);
file_put_contents("$d/src.txt", 'source data');
$f = "$d/a.zip";
@unlink($f);

$zip = new ZipArchive;
var_dump($zip->open($f, ZipArchive::CREATE | ZipArchive::OVERWRITE));
var_dump($zip->addFile("$d/src.txt", 'renamed.txt'));
var_dump($zip->addFile("$d/missing.txt"));
var_dump($zip->addFile("$d/src.txt", 'renamed.txt', 0, 3));
var_dump($zip->numFiles);
var_dump($zip->setCommentName('renamed.txt', 'entry comment'));
var_dump($zip->setArchiveComment('archive comment'));
var_dump($zip->setCompressionName('renamed.txt', ZipArchive::CM_STORE));
var_dump($zip->close());

$zip = new ZipArchive;
$zip->open($f, ZipArchive::RDONLY);
var_dump($zip->getFromName('renamed.txt'));
var_dump($zip->getCommentName('renamed.txt'));
var_dump($zip->getArchiveComment());
var_dump($zip->getStream('renamed.txt') !== false);
$zip->close();

// replaceFile on a fresh archive fails; on an existing entry works
$zip = new ZipArchive;
$zip->open($f);
var_dump($zip->replaceFile("$d/src.txt", 0));
var_dump($zip->close());

// register*Callback return values (never invoked without writes)
$zip = new ZipArchive;
$zip->open($f, ZipArchive::RDONLY);
var_dump($zip->registerProgressCallback(0.0, function ($r) {}));
var_dump($zip->registerCancelCallback(function () { return 0; }));
$zip->close();

foreach (['a.zip','src.txt'] as $n) @unlink("$d/$n");
@rmdir($d);
