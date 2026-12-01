<?php
// requires: phar zlib

if (!isset($argv[1])) {
    $child = proc_open(
        [PHP_BINARY, '-n', '-d', 'phar.readonly=0', __FILE__, 'writable'],
        [1 => STDOUT, 2 => STDERR],
        $pipes,
    );
    exit(proc_close($child));
}

$dir = sys_get_temp_dir() . '/phar-write-' . bin2hex(random_bytes(8));
mkdir($dir);
$path = "$dir/archive.phar";
$url = "phar://$path/item.txt";
try {
    $context = stream_context_create(['phar' => [
        'compress' => Phar::GZ,
        'metadata' => ['revision' => 1],
    ]]);
    $writer = fopen($url, 'w+', false, $context);
    fwrite($writer, 'original');
    fclose($writer);

    $archive = new Phar($path);
    var_dump($archive['item.txt']->isCompressed(Phar::GZ), $archive['item.txt']->getMetadata());
    $reader = fopen($url, 'r');
    var_dump(@fopen($url, 'w') === false, @unlink($url) === false);
    var_dump(stream_get_contents($reader));

    $append = new SplFileObject($url, 'rb+');
    $append->fseek(0, SEEK_END);
    var_dump($append->fwrite(' updated'));
    unset($append);
    var_dump(file_get_contents($url));
    fclose($reader);

    $writer = fopen($url, 'w+');
    var_dump(fstat($writer)['size'], stream_get_contents($writer));
    fclose($writer);
    var_dump(file_get_contents($url));

    $writer = fopen("phar://$path/empty.txt", 'w');
    fclose($writer);
    var_dump(file_get_contents("phar://$path/empty.txt"));
} finally {
    unset($archive);
    if (is_file($path)) {
        unlink($path);
    }
    rmdir($dir);
}
