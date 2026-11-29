<?php
// requires: ffi

$directory = tempnam(sys_get_temp_dir(), 'ffi-preload-');
unlink($directory);
mkdir($directory);
$first = $directory . '/header-1.h';
$second = $directory . '/header-2.h';
$default = $directory . '/default.h';
$scope = <<<C
// The scope directive can contain multiline C comments.
#define IGNORED 1
#define/* define */FFI_SCOPE /* scope
name */ "PreloadTest"

C;
file_put_contents($first, $scope . 'typedef int preload_int; int abs(int);');
file_put_contents($second, $scope . 'size_t strlen(const char *);');
file_put_contents($default, 'int abs(int);');

try {
    $child = <<<'PHP'
foreach (glob($argv[1] . '/*.h') as $file) {
    unlink($file);
}
$first = FFI::scope('PreloadTest');
$second = FFI::scope('PreloadTest');
var_dump($first !== $second, $first->abs(-23), $second->strlen('loaded'));
var_dump($first->type('preload_int')->getSize(), FFI::scope('C')->abs(-7));
try {
    FFI::scope('preloadtest');
} catch (FFI\Exception $exception) {
    echo $exception->getMessage(), "\n";
}
PHP;
    $preload = $directory . '/missing-*.h' . PATH_SEPARATOR
        . $directory . '/header-*.h' . PATH_SEPARATOR . $default;
    $cli = escapeshellarg(PHP_BINARY) . ' -n -d ';
    passthru($cli . escapeshellarg("ffi.preload=$preload") . ' -r '
        . escapeshellarg($child) . ' -- ' . escapeshellarg($directory), $status);
    var_dump($status);

    $missing = $directory . '/absent.h';
    $command = $cli . escapeshellarg("ffi.preload=$missing") . ' -r ' . escapeshellarg('echo "ran";');
    $lines = [];
    exec($command . ' 2>&1', $lines, $status);
    echo str_replace($directory, '<fixture>', implode("\n", $lines)), "\n";
    var_dump($status);
} finally {
    foreach (glob($directory . '/*.h') as $file) {
        unlink($file);
    }
    rmdir($directory);
}
