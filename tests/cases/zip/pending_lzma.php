<?php
// requires: zip
if (!ZipArchive::isCompressionMethodSupported(14)) return;
$file = sys_get_temp_dir() . '/php-rs-zip-lzma-' . getmypid() . '.zip';
$z = new ZipArchive;
$z->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE);
// A fixed method-14 payload keeps prefix offsets independent of the encoder.
$packed = hex2bin('091405005d0000040000309c8868318cc3b836fd0af8336ce3713b9e7f23ffffcd070000');
$original = str_repeat('arbitrary', 100);
// New members have no end-marker flag and use the input length as the size.
$z->addFromString('a', hex2bin('091405005d000004000030c1fbffffffe0000000'));
$z->setCompressionIndex(0, 14);
var_dump(@$z->getFromIndex(0, 1), $z->status);
$z->addFromString('a', $packed);
var_dump($z->getFromIndex(0, 5), @$z->getFromIndex(0), $z->status);
$z->close();
$z->open($file);
// The saved entry has the LZMA end-marker flag. Its replacement can expand
// beyond the size returned by statIndex() before close.
for ($i = 0; $i <= strlen($packed); $i++) {
    $z->addFromString('a', substr($packed, 0, $i));
    $z->setCompressionIndex(0, 14);
    $prefix = $z->getFromIndex(0, 1024);
    $s = $z->getStreamName('a');
    $stream = stream_get_contents($s);
    fclose($s);
    var_dump(strlen($prefix), $stream === $prefix, $prefix === substr($original, 0, strlen($prefix)));
}
$z->close();
$z->open($file);
var_dump($z->getFromIndex(0) === $packed);
$z->close();
unlink($file);
