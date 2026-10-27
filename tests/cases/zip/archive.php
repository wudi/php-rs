<?php
// ZipArchive create/add/close/read round trip (libzip FFI)
$d = sys_get_temp_dir() . '/php-rs-zip-arch';
@mkdir($d);
$f = "$d/a.zip";
@unlink($f);

$zip = new ZipArchive;
var_dump($zip->open($f, ZipArchive::CREATE | ZipArchive::OVERWRITE));
var_dump($zip->addFromString('dir/file.txt', "hello\nworld\n"));
var_dump($zip->addEmptyDir('empty-dir'));
var_dump($zip->addFromString('overwrite.txt', 'v1'));
var_dump($zip->addFromString('overwrite.txt', 'v2', ZipArchive::FL_OVERWRITE));
var_dump($zip->numFiles);
var_dump($zip->getStream('overwrite.txt') === false);
var_dump($zip->close());

// read back
$zip = new ZipArchive;
var_dump($zip->open($f, ZipArchive::RDONLY));
var_dump($zip->numFiles);
var_dump($zip->getNameIndex(0));
var_dump($zip->getFromName('dir/file.txt'));
var_dump($zip->getFromIndex(1));
var_dump($zip->locateName('DIR/FILE.TXT', ZipArchive::FL_NOCASE));
var_dump($zip->count());
$fp = $zip->getStream('dir/file.txt');
var_dump(stream_get_contents($fp));
fclose($fp);
$st = $zip->statName('dir/file.txt');
var_dump($st['name'], $st['size']);
var_dump($zip->comment);
var_dump($zip->close());

// append mode
$zip = new ZipArchive;
var_dump($zip->open($f));
var_dump($zip->addFromString('later.txt', 'later'));
var_dump($zip->close());
$zip = new ZipArchive;
$zip->open($f, ZipArchive::RDONLY);
var_dump($zip->getFromName('later.txt'));
$zip->close();

// errors: missing entry, missing file
var_dump($zip->getFromName('nope'));
var_dump($zip->open("$d/never-exists.zip", ZipArchive::RDONLY));
$bad = new ZipArchive;
var_dump($bad->addFromString('x', 'y'));
$bad2 = new ZipArchive;
var_dump($bad2->open('', ZipArchive::CREATE));

foreach (['a.zip'] as $n) @unlink("$d/$n");
@rmdir($d);
