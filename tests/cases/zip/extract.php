<?php
// extractTo: dir entries, nested paths, overwrite behavior, selected entries
$d = sys_get_temp_dir() . '/php-rs-zip-extract';
@mkdir($d);
$f = "$d/a.zip";
@unlink($f);
$wd = "$d/out";
@mkdir($wd);

$zip = new ZipArchive;
$zip->open($f, ZipArchive::CREATE | ZipArchive::OVERWRITE);
$zip->addFromString('plain.txt', 'plain');
$zip->addFromString('sub/deep/nested.txt', "nested\n");
$zip->addEmptyDir('dir-entry/');
$zip->addFromString('sub/overwrite.txt', 'old');
$zip->close();

$zip = new ZipArchive;
$zip->open($f, ZipArchive::RDONLY);
var_dump($zip->extractTo($wd));
var_dump(is_dir("$wd/dir-entry"));
var_dump(file_get_contents("$wd/sub/deep/nested.txt"));
var_dump(file_get_contents("$wd/plain.txt"));

// extract one entry only
$d2 = "$d/out2";
@mkdir($d2);
var_dump($zip->extractTo($d2, 'plain.txt'));
var_dump(file_exists("$d2/plain.txt"), file_exists("$d2/sub/deep/nested.txt"));

// array with a bad entry: extractTo stops but keeps going past valid ones?
$d3 = "$d/out3";
@mkdir($d3);
var_dump($zip->extractTo($d3, ['plain.txt', 'no-such.txt', 'sub/deep/nested.txt']));
var_dump(file_exists("$d3/plain.txt"), file_exists("$d3/sub/deep/nested.txt"));

// overwrite: extracting over an existing file replaces contents
var_dump(file_get_contents("$wd/sub/overwrite.txt"));
$zip->close();

$zip = new ZipArchive;
$zip->open($f, ZipArchive::RDONLY);
$zip->addFromString('sub/overwrite.txt', 'new', ZipArchive::FL_OVERWRITE);
$zip->close();

$zip = new ZipArchive;
$zip->open($f, ZipArchive::RDONLY);
$d4 = "$d/out4";
@mkdir($d4);
$zip->extractTo($d4);
var_dump(file_get_contents("$d4/sub/overwrite.txt"));
// extractTo into a nonexistent dir warns
var_dump(@$zip->extractTo("$d/nope/deeper"));
var_dump($zip->close());

function rrmdir($p) {
    if (is_dir($p)) {
        foreach (scandir($p) as $e) {
            if ($e === '.' || $e === '..') continue;
            $c = "$p/$e";
            is_dir($c) ? rrmdir($c) : @unlink($c);
        }
        @rmdir($p);
    }
}
rrmdir($d);
