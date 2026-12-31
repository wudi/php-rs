<?php
// requires: zip
// Existing directory metadata remains visible until the replacement is committed.
$base = sys_get_temp_dir() . '/php-rs-zip-replace-' . getmypid();
$file = "$base.zip";
$source = "$base.txt";
file_put_contents($source, str_repeat('b', 100));
chmod($source, 0600);
function describeEntry($zip) {
    $zip->getExternalAttributesIndex(0, $os, $attrs);
    $stat = $zip->statIndex(0);
    var_dump($os, decoct($attrs >> 16), $stat['comp_method'], $stat['comp_size'], $zip->getCommentIndex(0));
}
foreach (['string', 'file', 'explicit'] as $mode) {
    $zip = new ZipArchive;
    $zip->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE);
    $zip->addFromString('old', 'original');
    $zip->setCommentIndex(0, 'retained');
    $zip->setExternalAttributesIndex(0, ZipArchive::OPSYS_UNIX, 0100751 << 16);
    $zip->setCompressionIndex(0, ZipArchive::CM_STORE);
    $zip->close();
    $zip->open($file);
    $zip->renameIndex(0, 'new');
    if ($mode === 'explicit') {
        $zip->setExternalAttributesIndex(0, ZipArchive::OPSYS_UNIX, 0100700 << 16);
        $zip->setCompressionIndex(0, ZipArchive::CM_STORE);
    }
    if ($mode === 'string') {
        var_dump($zip->addFromString('new', str_repeat('b', 100)));
    } else {
        var_dump($zip->replaceFile($source, 0));
    }
    describeEntry($zip);
    var_dump($zip->close(), $zip->open($file));
    describeEntry($zip);
    var_dump($zip->getFromName('new') === file_get_contents($source));
    $zip->close();
}
unlink($source);
unlink($file);
