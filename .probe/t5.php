<?php
function mk($f, $enc) {
    @unlink($f);
    $z = new ZipArchive;
    $z->open($f, ZipArchive::CREATE|ZipArchive::OVERWRITE);
    $z->addFromString('a.txt', str_repeat("x", 100000));
    if ($enc) $z->setEncryptionName('a.txt', ZipArchive::EM_AES_256, 'pw');
    $z->close();
}
foreach ([false, true] as $enc) {
    $f = sys_get_temp_dir()."/pz_".getmypid()."_".(int)$enc.".zip";
    mk($f, $enc);
    $z = new ZipArchive;
    $z->open($f, ZipArchive::RDONLY);
    if ($enc) $z->setPassword('pw');
    $s = $z->getStream('a.txt');
    var_dump(fread($s, 10));
    var_dump($z->close());
    var_dump($z->status, $z->statusSys, $z->getStatusString());
    $r = stream_get_contents($s);
    var_dump(strlen($r));
    fclose($s);
    @unlink($f);
}
