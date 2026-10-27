<?php
// the progress callback fires at close with 0 and 1 (gh18431 regression)
$d = sys_get_temp_dir() . '/php-rs-zip-progress';
@mkdir($d);
$f = "$d/a.zip";
@unlink($f);

$states = [];
$zip = new ZipArchive;
var_dump($zip->open($f, ZipArchive::CREATE));
var_dump($zip->registerProgressCallback(0.5, function (float $r) use (&$states) { $states[] = $r; }));
var_dump($zip->registerProgressCallback(0.5, function (float $r) use (&$states) { $states[] = $r * 10; }));
var_dump($zip->addFromString('foo', 'entry #1'));
var_dump($zip->close());
var_dump($states);

// cancel callback: return 0 lets the write proceed
$f2 = "$d/b.zip";
@unlink($f2);
$zip = new ZipArchive;
$zip->open($f2, ZipArchive::CREATE);
var_dump($zip->registerCancelCallback(function () { return 0; }));
var_dump($zip->addFromString('bar', 'x'));
var_dump($zip->close());

// a cancel callback throwing aborts the close with the exception
$f3 = "$d/c.zip";
@unlink($f3);
$zip = new ZipArchive;
$zip->open($f3, ZipArchive::CREATE);
$zip->registerCancelCallback(function () { throw new RuntimeException('cancel!'); });
$zip->addFromString('baz', 'y');
try {
    $zip->close();
    echo "no exception\n";
} catch (RuntimeException $e) {
    echo 'caught: ', $e->getMessage(), "\n";
}

foreach (['a.zip','b.zip','c.zip'] as $n) @unlink("$d/$n");
@rmdir($d);
