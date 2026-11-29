<?php
// requires: ffi

$directory = tempnam(sys_get_temp_dir(), 'ffi-native-funcs-');
unlink($directory);
mkdir($directory);
$source = $directory . '/operations.c';
$library = $directory . '/operations.' . (PHP_OS_FAMILY === 'Darwin' ? 'dylib' : 'so');

try {
    file_put_contents($source, <<<'C'
typedef int (*Operation)(int, int);
int probe_add(int a, int b) { return a + b; }
static int probe_subtract(int a, int b) { return a - b; }
Operation probe_current = probe_subtract;
Operation probe_empty = 0;
Operation probe_choose(void) { return probe_subtract; }
int probe_apply(Operation op, int a, int b) { return op(a, b); }
C);
    $flags = PHP_OS_FAMILY === 'Darwin' ? '-dynamiclib' : '-shared -fPIC';
    passthru('cc ' . $flags . ' -o ' . escapeshellarg($library) . ' ' . escapeshellarg($source), $status);
    if ($status !== 0) {
        throw new RuntimeException('C fixture compilation failed');
    }

    $ffi = FFI::cdef(<<<'C'
typedef int (*Operation)(int, int);
int probe_add(int, int);
extern Operation probe_current;
extern Operation probe_empty;
Operation probe_choose(void);
int probe_apply(Operation, int, int);
C, $library);
    $add = $ffi->probe_add;
    var_dump($add(6, 7), call_user_func($add, 11, 12));
    var_dump(is_callable($add, false, $name), $name);
    var_dump(($ffi->probe_current)(21, 8));
    $ffi->probe_current = $add;
    var_dump(($ffi->probe_current)(21, 8), $ffi->probe_apply($add, 2, 3));
    $subtract = $ffi->probe_choose();
    var_dump($subtract(17, 4));
    try {
        Closure::fromCallable($subtract);
    } catch (TypeError $exception) {
        echo $exception->getMessage(), "\n";
    }
    var_dump(FFI::typeof($add)->getName(), FFI::typeof($add[0])->getName());
    var_dump(FFI::isNull($ffi->probe_empty), $ffi->probe_empty, is_callable($ffi->new('Operation')));
    try {
        $add(1);
    } catch (FFI\Exception $exception) {
        echo $exception->getMessage(), "\n";
    }
} finally {
    foreach (glob($directory . '/*') as $file) {
        unlink($file);
    }
    rmdir($directory);
}
