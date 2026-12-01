<?php
// requires: phar

if (!isset($argv[1])) {
    $child = proc_open(
        [PHP_BINARY, '-n', '-d', 'phar.readonly=0', __FILE__, 'writable'],
        [1 => STDOUT, 2 => STDERR],
        $pipes
    );
    exit(proc_close($child));
}

$directory = realpath(sys_get_temp_dir()) . '/php-rs-phar-' . bin2hex(random_bytes(8));
mkdir($directory);
$broken = "$directory/broken.phar";
$archivePath = "$directory/valid.phar";
$absent = "$directory/missing.phar";
set_error_handler(static function (int $severity, string $message) use ($directory): bool {
    echo str_replace($directory, '<directory>', $message), "\n";
    return true;
});
try {
    $stub = '<?php __HALT_COMPILER();';
    file_put_contents($broken, $stub);
    var_dump(mkdir("phar://$broken/subdir"), file_get_contents($broken) === $stub);

    $archive = new Phar($archivePath);
    $archive['file.txt'] = 'file';
    $archive['group/member.txt'] = 'member';
    $archive->addEmptyDir('empty');
    $archive->addEmptyDir('empty/');
    $archive->addEmptyDir('/leading');
    var_dump(isset($archive['empty']), isset($archive['leading']));
    $url = "phar://$archivePath";
    var_dump(rmdir("$url/file.txt"), file_get_contents("$url/file.txt"));
    var_dump(rmdir("$url/group"), file_get_contents("$url/group/member.txt"));
    var_dump(rmdir("$url/absent"), rmdir("$url/"));
    var_dump(rmdir("phar://$absent/subdir"), file_exists($absent));
    var_dump(rmdir("$url/empty"), file_exists("$url/empty"));
} finally {
    restore_error_handler();
    unset($archive);
    foreach ([$broken, $archivePath, $absent] as $path) {
        if (file_exists($path)) {
            unlink($path);
        }
    }
    rmdir($directory);
}
