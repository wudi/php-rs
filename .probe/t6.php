<?php
foreach ([20, 8000, 9000, 100000] as $len) {
    $f = sys_get_temp_dir()."/pz2_".getmypid()."_$len.zip";
    @unlink($f);
    $z = new ZipArchive;
    $z->open($f, ZipArchive::CREATE|ZipArchive::OVERWRITE);
    $z->addFromString('a.txt', str_repeat("x", $len));
    $z->close();
    $z = new ZipArchive;
    $z->open($f, ZipArchive::RDONLY);
    $s = $z->getStream('a.txt');
    var_dump(fread($s, 5));
    $z->close();
    $tot = 0;
    while (!feof($s)) {
        $r = fread($s, 1000);
        $tot += strlen($r);
    }
    echo "len=$len total=$tot\n";
    fclose($s);
    @unlink($f);
}
