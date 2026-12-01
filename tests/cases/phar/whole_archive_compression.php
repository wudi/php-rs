<?php
// requires: phar zlib bz2

if (($argv[1] ?? '') === 'reopen') {
    $archive = $argv[2] === 'tar' ? new PharData($argv[3]) : new Phar($argv[3]);
    var_dump($archive->isCompressed(), $archive['changed']->getContent(), $archive['unchanged']->getContent());
    exit;
}

if (($argv[1] ?? '') === 'update') {
    [, , $format, $target, $method] = $argv;
    $compressed = $format === 'tar' ? new PharData($target) : new Phar($target);
    $compressed->startBuffering();
    $compressed['changed'] = 'after buffering';
    $compressed['added'] = 'new entry';
    $compressed->stopBuffering();
    if ($format === 'phar') {
        $stream = fopen("phar://$target/changed", 'r+');
        var_dump(fwrite($stream, 'updated payload'), fflush($stream));
        fclose($stream);
        $compressed->setStub('<?php echo "custom"; __HALT_COMPILER();');
        var_dump(str_contains($compressed->getStub(), 'echo "custom";'));
    }
    var_dump($compressed->isCompressed() === (int) $method);
    var_dump($compressed['added']->getContent());
    exit;
}

function runChild(array $arguments): void
{
    $process = proc_open(
        [PHP_BINARY, '-n', '-d', 'phar.readonly=0', __FILE__, ...$arguments],
        [1 => ['pipe', 'w'], 2 => ['redirect', 1]],
        $pipes
    );
    echo stream_get_contents($pipes[1]);
    fclose($pipes[1]);
    $status = proc_close($process);
    if ($status !== 0) {
        exit($status);
    }
}

if (!isset($argv[1])) {
    runChild(['write']);
    exit;
}

$directory = realpath(sys_get_temp_dir()) . '/php-rs-phar-' . bin2hex(random_bytes(8));
mkdir($directory);
try {
    foreach (['phar', 'tar'] as $format) {
        $path = "$directory/archive.$format";
        $archive = $format === 'tar' ? new PharData($path) : new Phar($path);
        $archive['changed'] = 'before';
        $archive['unchanged'] = 'keep this payload';

        foreach ([Phar::GZ => "\x1f\x8b\x08", Phar::BZ2 => 'BZh'] as $method => $magic) {
            $compressed = $archive->compress($method);
            $target = $compressed->getPath();
            var_dump($compressed->isCompressed() === $method);

            runChild(['update', $format, $target, (string) $method]);
            var_dump(str_starts_with(file_get_contents($target), $magic));
            runChild(['reopen', $format, $target]);
        }
    }
} finally {
    unset($archive, $compressed);
    foreach (glob("$directory/*") as $path) {
        unlink($path);
    }
    rmdir($directory);
}
