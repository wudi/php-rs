<?php
// requires: zip
$path = sys_get_temp_dir() . '/php-rs-zip-names-' . getmypid() . '.zip';
$z = new ZipArchive;
$z->open($path, ZipArchive::CREATE | ZipArchive::OVERWRITE);
var_dump($z->addFromString('', 'empty'));
var_dump($z->addFromString("\x82.txt", 'cp437', ZipArchive::FL_ENC_CP437));
var_dump($z->addFromString("ü.txt", 'forced', ZipArchive::FL_ENC_CP437));
var_dump($z->addFromString("\x84", 'invalid', ZipArchive::FL_ENC_UTF_8));
var_dump($z->addFromString("a\0b", 'nul'));
var_dump($z->setArchiveComment("x\0y"));
var_dump($z->setCommentIndex(1, "x\0y"), $z->getCommentIndex(1));
foreach ([0, ZipArchive::FL_ENC_RAW, ZipArchive::FL_ENC_STRICT] as $flags) {
    var_dump(bin2hex($z->getNameIndex(2, $flags)));
}
var_dump($z->close(), $z->open($path));
for ($i = 0; $i < $z->numFiles; $i++) {
    foreach ([0, ZipArchive::FL_ENC_RAW, ZipArchive::FL_ENC_STRICT] as $flags) {
        var_dump(bin2hex($z->getNameIndex($i, $flags)));
    }
}
var_dump($z->getFromName("é.txt"), $z->close());
unlink($path);
