<?php
// requires: zip

// The stream can outlive the Fiber that registered the archive callback.
function release_archive(bool $explicit): void {
    $path = tempnam(sys_get_temp_dir(), 'zip-fiber-');
    try {
        $zip = new ZipArchive();
        $zip->open($path, ZipArchive::CREATE | ZipArchive::OVERWRITE);
        $zip->addFromString('old', 'old');
        $zip->close();
        $zip->open($path);
        $stream = $zip->getStream('old');
        $zip->addFromString('new', str_repeat('new', 1000));
        $register = new Fiber(static function () use ($zip) {
            $zip->registerProgressCallback(0.0, static function (float $progress): void {
                if ($progress === 0.0) {
                    echo "progress\n";
                }
            });
        });
        $register->start();
        unset($register, $zip);
        echo "before stream release\n";
        if ($explicit) {
            fclose($stream);
        } else {
            unset($stream);
        }
        echo "after stream release\n";
    } finally {
        unlink($path);
    }
}
release_archive(true);
release_archive(false);
