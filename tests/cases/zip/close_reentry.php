<?php
// requires: zip
// ZIP callbacks and close warnings can reenter the archive.
$path = tempnam(sys_get_temp_dir(), 'zip-close-reentry-');
unlink($path);
$source = $path . '.txt';

foreach (['close', 'open', 'destruct'] as $operation) {
    $zip = new ZipArchive();
    $zip->open($path, ZipArchive::CREATE | ZipArchive::OVERWRITE);
    $zip->addFromString('entry.txt', str_repeat('x', 10000));
    $weak = WeakReference::create($zip);
    $zip->registerProgressCallback(0.0, static function () use ($weak, $operation) {
        static $ran = false;
        if ($ran) {
            return;
        }
        $ran = true;
        $archive = $weak->get();
        echo $operation, ': ', $archive->count(), "\n";
        foreach (['deleteIndex', 'getStreamIndex'] as $method) {
            try {
                $archive->$method(0);
            } catch (Error $e) {
                echo $method, ': ', $e->getMessage(), "\n";
            }
        }
    });
    if ($operation === 'close') {
        var_dump($zip->close());
    } elseif ($operation === 'open') {
        var_dump($zip->open($path));
        $zip->close();
    } else {
        unset($zip);
        var_dump($weak->get());
    }
}

foreach ([false, true] as $destroy) {
    file_put_contents($source, 'contents');
    $zip = new ZipArchive();
    $zip->open($path, ZipArchive::CREATE | ZipArchive::OVERWRITE);
    $zip->addFile($source, 'missing.txt');
    unlink($source);
    $weak = WeakReference::create($zip);
    set_error_handler(static function () use ($weak) {
        try {
            $weak->get()->close();
        } catch (Error $e) {
            echo $e->getMessage(), "\n";
        }
        return true;
    });
    if ($destroy) {
        unset($zip);
        var_dump($weak->get());
    } else {
        var_dump($zip->close());
    }
    restore_error_handler();
}
unlink($path);
