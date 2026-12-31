<?php
// requires: zip
$base = sys_get_temp_dir() . '/php-rs-zip-metadata-' . getmypid();
$file = "$base.zip";
$source = "$base.txt";
file_put_contents($source, 'new contents');
chmod($source, 0600);
$z = new ZipArchive;
$z->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE);
$z->addFromString('a', 'original');
$z->setCommentIndex(0, 'comment');
$z->setExternalAttributesIndex(0, ZipArchive::OPSYS_UNIX, 0100640 << 16);
$z->addEmptyDir('dir');
$z->close();

// Restoring the original metadata cancels the pending rewrite.
$before = file_get_contents($file);
$z->open($file);
$z->getExternalAttributesIndex(0, $os, $attr);
var_dump($z->renameIndex(0, 'a'), $z->renameIndex(0, 'dir/'), $z->status);
var_dump($z->renameIndex(0, 'b'), $z->renameIndex(0, 'a'));
var_dump($z->setCommentName('a', 'temporary'), $z->setCommentName('a', 'comment'));
var_dump($z->setExternalAttributesIndex(0, $os, 0100755 << 16));
var_dump($z->setExternalAttributesIndex(0, $os, $attr));
$called = false;
$z->registerProgressCallback(0, function ($p) use (&$called) { $called = true; });
var_dump($z->setArchiveFlag(ZipArchive::AFL_RDONLY, 1), $z->close(), $called);
var_dump(file_get_contents($file) === $before);

// A no-op attribute setter lets a later replacement take its source mode.
$z->open($file);
$z->setExternalAttributesIndex(0, $os, $attr);
var_dump($z->addFile($source, 'a'), $z->close());
$z->open($file, ZipArchive::RDONLY);
$z->getExternalAttributesIndex(0, $os, $attr);
var_dump(decoct($attr >> 16));
foreach ([0, 9] as $i) {
    var_dump($z->renameIndex($i, 'dir/'), $z->status);
    var_dump($z->setCompressionIndex($i, 999), $z->status);
    var_dump($z->setMtimeIndex($i, 1262304000), $z->status);
    var_dump($z->deleteIndex($i), $z->status);
}
$z->clearError();
// Clearing an unset flag is a no-op even on a read-only archive.
// The Linux reference does not name flag 8 (AFL_WANT_TORRENTZIP).
var_dump($z->setArchiveFlag(8, 0), $z->status);
foreach ([0, ZipArchive::FL_UNCHANGED, ZipArchive::FL_NOCASE, ZipArchive::FL_NODIR,
          ZipArchive::FL_ENC_RAW, ZipArchive::FL_ENC_STRICT] as $flag) {
    $z->statIndex(9);
    var_dump($z->locateName('a', $flag), $z->status);
}
$z->close();

// A codec setter may restore metadata by index without undoing deletion.
$z->open($file);
var_dump($z->deleteIndex(0), $z->renameIndex(0, 'dir/'), $z->status);
$z->clearError();
var_dump($z->setCompressionIndex(0, ZipArchive::CM_STORE), $z->getNameIndex(0));
var_dump($z->locateName('a'), $z->locateName('a', ZipArchive::FL_NOCASE));
var_dump($z->getFromIndex(0), $z->status, $z->getFromIndex(0, 0, ZipArchive::FL_UNCHANGED));
var_dump($z->close(), $z->open($file), $z->numFiles, $z->getNameIndex(0));
$z->addFromString('new', 'test');
$z->unchangeIndex(1);
var_dump($z->setEncryptionIndex(1, ZipArchive::EM_NONE), $z->getNameIndex(1));
var_dump($z->statIndex(1)['comp_method'] ?? false, $z->getFromIndex(1), $z->status);
var_dump(@$z->close(), $z->status);
unlink($source);
unlink($file);
