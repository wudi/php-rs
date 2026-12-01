<?php
// requires: phar

$directory = realpath(sys_get_temp_dir()) . '/php-rs-phar-' . bin2hex(random_bytes(8));
mkdir($directory);
$path = "$directory/archive.phar";
try {
    $marker = '__halt_compiler();';
    $cases = [
        '',
        'blah',
        str_repeat('a', 18),
        str_repeat('a', 1024),
        str_repeat('a', 1041),
        str_repeat('a', 1042),
        str_repeat('a', 1023) . $marker,
        str_repeat('a', 1023) . $marker . 'z',
        str_repeat('a', 1024) . $marker,
    ];
    foreach ($cases as $source) {
        file_put_contents($path, $source);
        try {
            new Phar($path);
        } catch (UnexpectedValueException $error) {
            echo str_replace($path, '<archive>', $error->getMessage()), "\n";
        }
    }
} finally {
    unlink($path);
    rmdir($directory);
}
