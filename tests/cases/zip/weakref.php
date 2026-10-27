<?php
// WeakReference basics + the gh23276 shape: an archive outlived by its stream
$d = sys_get_temp_dir() . '/php-rs-zip-weak';
@mkdir($d);
$f = "$d/a.zip";
@unlink($f);

$o = new stdClass;
$w = WeakReference::create($o);
var_dump($w->get() === $o);
unset($o);
var_dump($w->get());

class Holder extends ZipArchive {
    public $stream;
}
$zip = new Holder;
$zip->open($f, ZipArchive::CREATE | ZipArchive::OVERWRITE);
$zip->addFromString('entry.txt', 'contents');
$zip->close();
$zip->open($f, ZipArchive::RDONLY);
$zip->stream = $zip->getStream('entry.txt');
$ref = WeakReference::create($zip);
unset($zip);
var_dump($ref->get());
var_dump(stream_get_contents($ref->get()->stream));
fclose($ref->get()->stream);
$ref->get()->close();

try {
    new WeakReference;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

foreach (['a.zip'] as $n) @unlink("$d/$n");
@rmdir($d);
