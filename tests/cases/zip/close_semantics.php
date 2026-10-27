<?php
// close(): empty archives are deleted (bug_gh8781), stat cache is cleared,
// close is idempotent-ish, error status after failed close
$d = sys_get_temp_dir() . '/php-rs-zip-close';
@mkdir($d);
$f = "$d/a.zip";

// an empty file + CREATE|OVERWRITE is deleted at close
touch($f);
var_dump(is_file($f));
$zip = new ZipArchive;
$zip->open($f, ZipArchive::CREATE | ZipArchive::OVERWRITE);
$zip->close();
var_dump(is_file($f));

// filesize on the archive right after close is not served from a stale cache
$zip = new ZipArchive;
$zip->open($f, ZipArchive::CREATE);
$zip->addFromString('x', str_repeat('y', 100));
var_dump($zip->close());
clearstatcache();
var_dump(filesize($f) > 100);

// double close: the second is a no-op returning true (object detached)
$zip = new ZipArchive;
$zip->open($f);
var_dump($zip->close());
var_dump($zip->close());
var_dump($zip->status);

// open twice: the first archive is closed implicitly
$z1 = new ZipArchive;
$z1->open($f);
$z1->addFromString('a', '1');
var_dump($z1->open($f));
$z1->close();

// EXCL refuses to overwrite
$f2 = "$d/b.zip";
@unlink($f2);
$z2 = new ZipArchive;
var_dump($z2->open($f2, ZipArchive::CREATE | ZipArchive::EXCL));
$z2->close();
$z3 = new ZipArchive;
var_dump($z3->open($f2, ZipArchive::CREATE | ZipArchive::EXCL));
$z3->close();

foreach (['a.zip','b.zip'] as $n) @unlink("$d/$n");
@rmdir($d);
