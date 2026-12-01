<?php
// requires: ffi

$darwin = PHP_OS_FAMILY === 'Darwin';
$c = FFI::cdef(<<<'C'
typedef int (*Unary)(int);
int abs(int);
int snprintf(char *buffer, size_t length, const char *format, ...);
void *memset(void *buffer, int byte, size_t length);
const char *strchr(const char *input, int character);
C, $darwin ? '/usr/lib/libSystem.B.dylib' : 'libc.so.6');

$math = FFI::cdef('double pow(double, double);',
    $darwin ? '/usr/lib/libSystem.B.dylib' : 'libm.so.6');
var_dump($c->abs(-37), $math->pow(2.5, 3));

$buffer = $c->new('char[48]');
$format = 'value=%ld %.2f %s';
var_dump($c->snprintf($buffer, FFI::sizeof($buffer), $format, 17, 3.5, 'ready'));
var_dump(FFI::string($buffer), $c->strchr($buffer, ord('=')));
$pointer = $c->memset($buffer, ord('_'), 5);
var_dump(FFI::string($pointer, 5), FFI::string($buffer));
var_dump($c->strchr('plain', ord('=')));

$signature = $c->type('Unary')->getPointerType();
var_dump($signature->getKind() === FFI\CType::TYPE_FUNC);
var_dump($c->type('Unary')->getName());
var_dump($signature->getFuncReturnType()->getName());
var_dump($signature->getFuncParameterCount(), $signature->getFuncParameterType(0)->getSize());

$header = tempnam(sys_get_temp_dir(), 'ffi-header-');
try {
    file_put_contents($header, "#define FFI_SCOPE \"NativeCallTest\"\nsize_t strlen(const char *text);\n");
    $loaded = FFI::load($header);
    var_dump($loaded->strlen('header'));
} finally {
    unlink($header);
}

foreach ([
    fn() => $c->abs(),
    fn() => $c->missing_native_function(),
    fn() => FFI::cdef('int nonexistent_phprs_native_function(void);'),
] as $operation) {
    try {
        $operation();
    } catch (FFI\Exception $exception) {
        echo $exception->getMessage(), "\n";
    }
}

$disabled = <<<'PHP'
var_dump(ini_set('ffi.enable', '1'));
try {
    FFI::cdef('int abs(int);');
} catch (FFI\Exception $exception) {
    echo $exception->getMessage(), "\n";
}
PHP;
passthru(escapeshellarg(PHP_BINARY) . ' -n -d ffi.enable=0 -r ' . escapeshellarg($disabled), $status);
var_dump($status);
