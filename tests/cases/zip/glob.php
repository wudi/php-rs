<?php
// addGlob / addPattern: options, open_basedir rejection, patterns
$d = sys_get_temp_dir() . '/php-rs-zip-glob';
@mkdir($d);
@mkdir("$d/sub");
file_put_contents("$d/one.txt", 'one');
file_put_contents("$d/two.log", 'two');
file_put_contents("$d/sub/three.txt", 'three');
$f = "$d/a.zip";
@unlink($f);

$zip = new ZipArchive;
var_dump($zip->open($f, ZipArchive::CREATE | ZipArchive::OVERWRITE));
var_dump($zip->addGlob("$d/*.txt", 0, ['add_path' => 'base/']));
var_dump($zip->numFiles);
var_dump($zip->getNameIndex(0));

// options: remove_all_path + pattern via addPattern
$z2 = new ZipArchive;
$f2 = "$d/b.zip";
@unlink($f2);
$z2->open($f2, ZipArchive::CREATE | ZipArchive::OVERWRITE);
var_dump($z2->addPattern('/\.txt$/', "$d/", ['remove_all_path' => true]));
var_dump($z2->numFiles);
$z2->close();

// empty result set is an empty array, not false
$z3 = new ZipArchive;
$f3 = "$d/c.zip";
@unlink($f3);
$z3->open($f3, ZipArchive::CREATE | ZipArchive::OVERWRITE);
var_dump($z3->addGlob("$d/*.nomatch", 0, []));
$z3->close();

// open_basedir rejection warns and returns false
$z4 = new ZipArchive;
$f4 = "$d/d.zip";
@unlink($f4);
$z4->open($f4, ZipArchive::CREATE | ZipArchive::OVERWRITE);
ini_set('open_basedir', '/nonexistent-php-rs-dir');
var_dump($z4->addGlob("$d/*.txt", 0, []));
ini_set('open_basedir', '');
$z4->close();

foreach (['a.zip','b.zip','c.zip','d.zip','one.txt','two.log'] as $n) @unlink("$d/$n");
@unlink("$d/sub/three.txt");
@rmdir("$d/sub");
@rmdir($d);
