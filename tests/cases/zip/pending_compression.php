<?php
// requires: zip
$file = sys_get_temp_dir() . '/php-rs-zip-pending-' . getmypid() . '.zip';
$z = new ZipArchive;
$text = str_repeat("bytes\0", 2000);
foreach ([8, 12, 14, 93, 95] as $method) {
    if (!ZipArchive::isCompressionMethodSupported($method)) continue;
    $z->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE);
    $z->addFromString('a', $text);
    $z->setCompressionIndex(0, $method);
    $z->close();

    $z->open($file);
    $packed = $z->getFromIndex(0, 0, ZipArchive::FL_COMPRESSED);
    $z->addFromString('a', $packed);
    // The default read is limited by the size reported for the new source.
    var_dump($z->getFromName('a') === substr($text, 0, strlen($packed)));
    var_dump($z->getFromIndex(0, 20000) === $text);
    $s = $z->getStreamName('a');
    if ($s === false) {
        var_dump($s, $z->status);
    } else {
        var_dump(stream_get_meta_data($s)['seekable'], stream_get_contents($s) === $text);
        fclose($s);
    }
    var_dump($z->getFromIndex(0, 0, ZipArchive::FL_UNCHANGED) === $text);
    var_dump($z->getFromIndex(0, 0, ZipArchive::FL_COMPRESSED), $z->status);
    $z->close();

    // Closing compresses the original input, even after a decoded read.
    $z->open($file);
    var_dump($z->getFromName('a') === $packed);
    $z->close();
}

$z->open($file);
set_error_handler(function ($code, $message) { echo $message, "\n"; });
foreach ([[8, "x"], [8, "not compressed"], [12, "!"], [14, "bad header"],
          [93, "abc"], [95, "short data"], [95, "not compressed"]] as [$method, $data]) {
    if (!ZipArchive::isCompressionMethodSupported($method)) continue;
    $z->addFromString('new', $data);
    $z->setCompressionName('new', $method);
    var_dump($z->getFromName('new'), $z->status);
    $s = $z->getStreamIndex(1);
    if ($s === false) {
        var_dump($s, $z->status);
    } else {
        var_dump(stream_get_meta_data($s)['seekable'], stream_get_contents($s));
        fclose($s);
    }
}
restore_error_handler();
$z->setCompressionIndex(1, ZipArchive::CM_STORE);
var_dump($z->getFromIndex(1));
$z->close();
unlink($file);
