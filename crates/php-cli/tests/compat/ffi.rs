#[test]
fn native_calls() {
    super::Case::new("ffi/native_calls.php", r##"<?php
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
"##)
        .with_script()
        .check(r#"int(37)
float(15.625)
int(19)
string(19) "value=17 3.50 ready"
string(14) "=17 3.50 ready"
string(5) "_____"
string(19) "_____=17 3.50 ready"
NULL
bool(true)
string(12) "int32_t(*)()"
string(7) "int32_t"
int(1)
int(4)
int(6)
Incorrect number of arguments for C function 'abs', expecting exactly 1 parameter
Attempt to call undefined C function 'missing_native_function'
Failed resolving C function 'nonexistent_phprs_native_function'
bool(false)
FFI API is restricted by "ffi.enable" configuration directive
int(0)
"#.as_bytes(), 0);
}

#[test]
fn native_function_pointers() {
    super::Case::new("ffi/native_function_pointers.php", r#"<?php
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
"#)
        .check(r#"int(13)
int(23)
bool(true)
string(19) "FFI\CData::__invoke"
int(13)
int(29)
int(5)
int(13)
Failed to create closure from callable
string(12) "int32_t(*)()"
string(9) "int32_t()"
bool(true)
NULL
bool(true)
Incorrect number of arguments for C function '__invoke', expecting exactly 2 parameters
"#.as_bytes(), 0);
}

#[test]
fn native_variables() {
    super::Case::new("ffi/native_variables.php", r#"<?php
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
"#)
        .check(r#"int(3)
int(11)
int(3)
int(11)
int(11)
int(11)
int(37)
int(37)
int(43)
int(37)
int(37)
Attempt to assign read-only C variable 'probe_revision'
Failed resolving C variable 'missing_probe_variable'
"#.as_bytes(), 0);
}

#[test]
fn preloaded_scopes() {
    super::Case::new("ffi/preloaded_scopes.php", r#"<?php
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
"#)
        .with_script()
        .check(r#"bool(true)
int(23)
int(6)
int(4)
int(7)
Failed loading scope 'preloadtest'
int(0)

Warning: FFI: failed pre-loading '<fixture>/absent.h', file doesn't exist in Unknown on line 0

Fatal error: Unable to start FFI module in Unknown on line 0
Stack trace:
#0 {main}
int(254)
"#.as_bytes(), 0);
}
