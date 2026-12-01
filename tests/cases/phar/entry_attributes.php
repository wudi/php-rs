<?php
// requires: phar

if (($argv[1] ?? '') === 'reopen') {
    $archive = new PharData($argv[2]);
    var_dump(basename($archive->getAlias()));
    foreach (['string.txt', 'kept.txt', 'partial.txt'] as $name) {
        $entry = $archive[$name];
        printf("%s %o\n", $name, $entry->getPerms() & 0777);
        var_dump($entry->getContent(), $entry->getMetadata());
    }
    exit;
}

$dir = sys_get_temp_dir() . '/phar-attributes-' . bin2hex(random_bytes(8));
mkdir($dir);
$source = "$dir/source.txt";
$path = "$dir/attributes.tar";
file_put_contents($source, 'payload');
chmod($source, 0400);
$oldMask = umask(0027);

try {
    $archive = new PharData($path);
    var_dump($archive->getAlias());
    $archive->addFromString('string.txt', 'old');
    $archive['string.txt']->setMetadata(['keep' => true]);
    $archive['string.txt']->chmod(0400);
    $archive->addFromString('string.txt', 'new');
    $archive->addFile($source, 'kept.txt');

    $stream = fopen($source, 'rb');
    fseek($stream, 2);
    $archive['partial.txt'] = $stream;
    fclose($stream);

    $archive->addEmptyDir('folder');
    try {
        $archive->addFromString('folder', 'file');
    } catch (BadMethodCallException $error) {
        echo str_replace($archive->getPath(), 'attributes.tar', $error->getMessage()), "\n";
    }

    $process = proc_open([PHP_BINARY, '-n', __FILE__, 'reopen', $path],
        [1 => STDOUT, 2 => STDERR], $pipes);
    var_dump(proc_close($process));
} finally {
    umask($oldMask);
    unset($archive);
    if (is_file($path)) {
        unlink($path);
    }
    unlink($source);
    rmdir($dir);
}
