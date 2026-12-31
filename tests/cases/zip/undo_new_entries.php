<?php
// requires: zip
// An undone addition keeps its index, but has no source for a later rewrite.
$file = sys_get_temp_dir() . '/php-rs-zip-undo-' . getmypid() . '.zip';
foreach (['undo', 'delete-undo', 'delete', 'undo-all', 'undo-add', 'undo-comment'] as $action) {
    echo "$action\n";
    $z = new ZipArchive;
    $z->open($file, ZipArchive::CREATE | ZipArchive::OVERWRITE);
    $z->addFromString('a', 'one');
    $z->addFromString('b', 'two');
    if ($action == 'delete' || $action == 'delete-undo') {
        var_dump($z->deleteIndex(0));
    }
    if ($action == 'undo') {
        var_dump($z->unchangeName('a'));
    } elseif ($action == 'delete-undo') {
        var_dump($z->unchangeIndex(0));
    } elseif ($action != 'delete') {
        var_dump($z->unchangeAll());
        if ($action == 'undo-add') {
            $z->addFromString('c', 'three');
        } elseif ($action == 'undo-comment') {
            $z->setArchiveComment('changed');
        }
    }
    var_dump($z->numFiles, $z->getNameIndex(0), $z->getNameIndex(1));
    var_dump($z->close(), $z->status, file_exists($file));
    @unlink($file);
}

$z = new ZipArchive;
$z->open($file, ZipArchive::CREATE);
$z->addFromString('existing', 'original');
$z->close();
$before = file_get_contents($file);
foreach ([false, true] as $edit) {
    $z->open($file);
    $z->addFromString('new', 'data');
    $z->unchangeAll();
    if ($edit) {
        $z->addFromString('existing', 'replacement');
    }
    var_dump($z->close(), $z->status, file_get_contents($file) === $before);
}
unlink($file);
