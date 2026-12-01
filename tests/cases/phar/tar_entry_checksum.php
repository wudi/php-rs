<?php
// requires: phar

if (isset($argv[1])) {
    $archive = new PharData($argv[1]);
    $entry = $archive['file.txt'];
    var_dump($entry->isCRCChecked(), $entry->getCRC32(), $entry->getContent());
    exit;
}

$directory = realpath(sys_get_temp_dir()) . '/php-rs-phar-' . bin2hex(random_bytes(8));
mkdir($directory);
$path = "$directory/archive.tar";
try {
    $archive = new PharData($path);
    $archive['file.txt'] = 'payload';
    $entry = $archive['file.txt'];

    $header = substr(file_get_contents($path), 0, 512);
    $field = substr($header, 148, 8);
    $checksum = array_sum(unpack('C*', substr_replace($header, str_repeat(' ', 8), 148, 8)));
    var_dump($entry->isCRCChecked(), $entry->getCRC32() === $checksum);
    var_dump(octdec(rtrim($field, " \0")) === $checksum, $field[7] === ' ');
    var_dump(substr($header, 108, 16) === str_repeat("\0", 16));

    $child = proc_open(
        [PHP_BINARY, '-n', __FILE__, $path],
        [1 => ['pipe', 'w'], 2 => ['redirect', 1]],
        $pipes
    );
    echo stream_get_contents($pipes[1]);
    fclose($pipes[1]);
    var_dump(proc_close($child));
} finally {
    unset($archive);
    unlink($path);
    rmdir($directory);
}
