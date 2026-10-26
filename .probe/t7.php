<?php
$f = sys_get_temp_dir()."/pz3_".getmypid().".zip";
@unlink($f);
$z = new ZipArchive;
$z->open($f, ZipArchive::CREATE|ZipArchive::OVERWRITE);
$z->addFromString('a.txt', 'aaaaaaaaaaaaaaaaaaaa');
$z->close();
$z = new ZipArchive;
$z->open($f, ZipArchive::RDONLY);
$s = $z->getStream('a.txt');
var_dump(stream_get_meta_data($s));
$z->close();
$tot = 0;
$i = 0;
while (!feof($s) && $i < 30) {
    $r = fread($s, 4);
    echo "iter $i got ", strlen($r), " eof=", (int)feof($s), " tell=", var_export(ftell($s), true), "\n";
    $tot += strlen($r); $i++;
}
echo "total=$tot\n";
fclose($s);
@unlink($f);
