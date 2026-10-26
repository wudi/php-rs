<?php
$f = sys_get_temp_dir()."/probe_".getmypid().".zip";
@unlink($f);
$z = new ZipArchive;
$z->open($f, ZipArchive::CREATE|ZipArchive::OVERWRITE);
$z->addFromString('a.txt', str_repeat("hello\n", 1000));
$z->close();
$z = new ZipArchive;
$z->open($f, ZipArchive::RDONLY);
$s = $z->getStream('a.txt');
var_dump(fread($s, 6));
var_dump($z->close());
var_dump($z->status, $z->statusSys);
var_dump(stream_get_contents($s));
fclose($s);
@unlink($f);
