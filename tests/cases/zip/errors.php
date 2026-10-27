<?php
// error paths: ZPP errors, status after failures, constants exist
var_dump(ZipArchive::CREATE, ZipArchive::OVERWRITE, ZipArchive::RDONLY, ZipArchive::ER_EXISTS);
var_dump(defined('ZipArchive::ER_OPEN'), defined('ZipArchive::FL_OVERWRITE'));
var_dump(ZipArchive::CM_STORE, ZipArchive::CM_DEFLATE);

$zip = new ZipArchive;
// uninitialized object errors
var_dump(@$zip->getNameIndex(0));
var_dump(@$zip->deleteIndex(0));
var_dump(@$zip->unchangeAll());
var_dump(@$zip->setCommentName('x', 'y'));
var_dump(@$zip->getStream('x'));

// empty name
var_dump($zip->open('', ZipArchive::CREATE));

$d = sys_get_temp_dir() . '/php-rs-zip-err';
@mkdir($d);
$f = "$d/a.zip";
@unlink($f);
$zip = new ZipArchive;
var_dump($zip->open($f, ZipArchive::CREATE));
var_dump($zip->addFromString('x.txt', 'x'));
var_dump($zip->deleteName('nope'));
var_dump($zip->deleteName('x.txt'));
var_dump($zip->numFiles);
var_dump($zip->close());
// opening a non-zip file
file_put_contents($f, 'not a zip');
$z2 = new ZipArchive;
var_dump($z2->open($f, ZipArchive::RDONLY));
var_dump($z2->getStatusString());
$z2->close();
var_dump($z2->status);

@unlink($f);
@rmdir($d);
