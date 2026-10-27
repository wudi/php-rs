<?php
// zip:// stream wrapper: read, seek, stat, metadata, append via stream
$d = sys_get_temp_dir() . '/php-rs-zip-stream';
@mkdir($d);
$f = "$d/a.zip";
@unlink($f);

$zip = new ZipArchive;
$zip->open($f, ZipArchive::CREATE | ZipArchive::OVERWRITE);
$zip->addFromString('a.txt', '0123456789');
$zip->addFromString('b.bin', "binary\0data\nhere");
$zip->close();

$fp = fopen("zip://$f#a.txt", 'rb');
var_dump(stream_get_contents($fp));
rewind($fp);
var_dump(fread($fp, 3));
var_dump(fseek($fp, -2, SEEK_END), ftell($fp));
var_dump(fgets($fp));
var_dump(fstat($fp)['size'] ?? 'no-size');
var_dump(stream_get_meta_data($fp)['wrapper_type']);
fclose($fp);

// binary-safe read with NUL bytes
$fp = fopen("zip://$f#b.bin", 'rb');
var_dump(bin2hex(stream_get_contents($fp)));
fclose($fp);

// missing entry: warning + false
$fp = @fopen("zip://$f#nope.txt", 'rb');
var_dump($fp);
var_dump(file_get_contents("zip://$f#a.txt"));
var_dump(@filesize("zip://$f#a.txt"));

// writing into the archive through the wrapper (append)
$fp = @fopen("zip://$f#a.txt", 'ab');
var_dump($fp);
if ($fp) fclose($fp);

// copies via copy() and file_get_contents on the wrapper
var_dump(copy("zip://$f#a.txt", "$d/copy.txt"));
var_dump(file_get_contents("$d/copy.txt"));

foreach (['a.zip', 'copy.txt'] as $n) @unlink("$d/$n");
@rmdir($d);
