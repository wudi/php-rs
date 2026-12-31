<?php
// requires: zip
if (!defined('ZipArchive::CM_ZSTD') ||
    !ZipArchive::isCompressionMethodSupported(ZipArchive::CM_ZSTD)) exit;
$file = sys_get_temp_dir() . '/php-rs-zstd-' . getmypid() . '.zip';
$zip = new ZipArchive;
$zip->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE);
$data = '';
for ($i = 0; $i < 4000; ++$i) {
    $data .= pack('V', $i % 557) . str_repeat(chr($i % 31), $i % 64);
}
$levels = [0, 1, 3, 10, 23];
foreach ($levels as $level) {
    $zip->addFromString("entry$level", $data);
    $zip->setCompressionName("entry$level", ZipArchive::CM_ZSTD, $level);
}
var_dump($zip->close(), $zip->open($file));
foreach ($levels as $level) {
    $name = "entry$level";
    $frames[$level] = $zip->getFromName($name, 0, ZipArchive::FL_COMPRESSED);
    var_dump($zip->getFromName($name) === $data);
}
var_dump($frames[0] === $frames[3], $frames[23] === $frames[3], $frames[1] !== $frames[10]);
$zip->close();
unlink($file);
