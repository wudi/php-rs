<?php
// requires: Phar

if (($argv[1] ?? null) === 'check') {
    var_dump(file_exists('phar://' . $argv[2] . '/mounted.txt'));
    var_dump(file_exists('phar://' . $argv[2] . '/moved-parent/mounted-dir/one.txt'));
    exit;
}
if (!isset($argv[1])) {
    $child = proc_open(
        [PHP_BINARY, '-n', '-d', 'phar.readonly=0', __FILE__, 'writable'],
        [1 => STDOUT, 2 => STDERR],
        $pipes,
    );
    exit(proc_close($child));
}

$root = tempnam(sys_get_temp_dir(), 'phar-mount-');
unlink($root);
mkdir($root);
$localFile = "$root/local.txt";
$localDir = "$root/local-dir";
mkdir($localDir);
file_put_contents($localFile, 'external file');
file_put_contents("$localDir/one.txt", 'one');
file_put_contents("$localDir/two.txt", 'two');
$archivePath = "$root/mounted.phar";
$stub = '<?php Phar::mount("mounted.txt", ' . var_export($localFile, true) . '); Phar::mount("parent/mounted-dir", ' . var_export($localDir, true) . '); __HALT_COMPILER();';

try {
    $archive = new Phar($archivePath, 0, 'mounted');
    $archive->setStub($stub);
    $archive['seed.txt'] = 'seed';
    $archive->addEmptyDir('parent');
    unset($archive);

    var_dump(include $archivePath);
    $url = 'phar://' . $archivePath . '/';
    var_dump(file_exists($url . 'mounted.txt'), file_get_contents($url . 'mounted.txt'));
    $archive = new Phar($archivePath);
    var_dump(isset($archive['mounted.txt']), $archive['mounted.txt']->getContent());
    Phar::mount($url . 'second.txt', $url . 'mounted.txt');
    var_dump(file_get_contents($url . 'second.txt'), filemtime($url . 'second.txt'));
    Phar::mount($url . 'from-archive.txt', $url . 'seed.txt');
    var_dump(file_get_contents($url . 'from-archive.txt'));
    var_dump(file_exists($url . 'parent/mounted-dir/one.txt'));
    var_dump(scandir($url . 'parent/mounted-dir'));
    var_dump(rename($url . 'parent', $url . 'moved-parent'));
    var_dump(file_exists($url . 'moved-parent/mounted-dir/one.txt'), file_exists($url . 'parent/mounted-dir/one.txt'));

    $child = proc_open(
        [PHP_BINARY, '-n', __FILE__, 'check', $archivePath],
        [1 => ['pipe', 'w'], 2 => ['redirect', 1]],
        $pipes,
    );
    echo stream_get_contents($pipes[1]);
    fclose($pipes[1]);
    var_dump(proc_close($child));
} finally {
    foreach (glob($root . '/*') as $path) {
        if (is_dir($path)) {
            foreach (glob($path . '/*') as $child) {
                unlink($child);
            }
            rmdir($path);
        } else {
            unlink($path);
        }
    }
    rmdir($root);
}
