<?php
// requires: ffi

$directory = tempnam(sys_get_temp_dir(), 'ffi-native-vars-');
unlink($directory);
mkdir($directory);
$source = $directory . '/globals.c';
$library = $directory . '/globals.' . (PHP_OS_FAMILY === 'Darwin' ? 'dylib' : 'so');

try {
    file_put_contents($source, <<<'C'
typedef struct { int first, second; } Pair;
int probe_count = 3;
const unsigned int probe_revision = 11;
Pair probe_pair = {13, 17};
int *probe_alias = &probe_count;
int probe_adjust(int delta) { return probe_count += delta; }
void probe_select(void) { probe_alias = &probe_pair.second; }
C);
    $flags = PHP_OS_FAMILY === 'Darwin' ? '-dynamiclib' : '-shared -fPIC';
    passthru('cc ' . $flags . ' -o ' . escapeshellarg($library) . ' ' . escapeshellarg($source), $status);
    if ($status !== 0) {
        throw new RuntimeException('C fixture compilation failed');
    }

    $ffi = FFI::cdef(<<<'C'
typedef struct { int first, second; } Pair;
extern int probe_count;
extern const unsigned int probe_revision;
extern Pair probe_pair;
extern int *probe_alias;
int probe_adjust(int);
void probe_select(void);
C, $library);

    var_dump($ffi->probe_count, $ffi->probe_revision, $ffi->probe_alias[0]);
    $ffi->probe_count->cdata = 9;
    var_dump($ffi->probe_adjust(2), $ffi->probe_count, $ffi->probe_alias[0]);
    $value = $ffi->new('int');
    $value->cdata = 31;
    $ffi->probe_count = $value;
    $ffi->probe_count += 6;
    var_dump($ffi->probe_count, $ffi->probe_alias[0]);

    $ffi->probe_select();
    $ffi->probe_alias[0] = 43;
    var_dump($ffi->probe_pair->second, $ffi->probe_count);
    $ffi->probe_alias = FFI::addr($ffi->probe_count);
    var_dump($ffi->probe_alias[0]);
    try {
        $ffi->probe_revision = 99;
    } catch (FFI\Exception $exception) {
        echo $exception->getMessage(), "\n";
    }
    try {
        FFI::cdef('extern int missing_probe_variable;', $library);
    } catch (FFI\Exception $exception) {
        echo $exception->getMessage(), "\n";
    }
} finally {
    foreach (glob($directory . '/*') as $file) {
        unlink($file);
    }
    rmdir($directory);
}
