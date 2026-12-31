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

#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
#[test]
fn native_abi() {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    let expected: &[u8] = r#"int(1)
float(5.75)
int(84)
float(1)
float(2.75)
float(3)
float(3)
float(4)
float(7.5)
float(6)
int(10)
int(31)
int(30)
int(31)
int(1069714)
float(42.5)
int(107)
float(94.5)
float(55.5)
float(4.75)
int(110)
int(10)
int(58)
int(30)
int(31)
float(1.75)
float(3.75)
int(43)
float(10.5)
int(33)
"#
    .as_bytes();
    #[cfg(all(not(target_os = "macos"), target_arch = "aarch64"))]
    let expected: &[u8] = r#"int(1)
float(5.75)
int(84)
float(1)
float(2.75)
float(3)
float(3)
float(4)
float(7.5)
float(6)
int(10)
int(31)
int(30)
int(20)
int(1069714)
float(42.5)
int(96)
float(94.5)
float(55.5)
float(4.75)
int(110)
int(10)
int(47)
int(30)
int(20)
float(1.75)
float(3.75)
int(43)
float(10.5)
int(33)
"#
    .as_bytes();
    #[cfg(target_arch = "x86_64")]
    let expected: &[u8] = r#"int(2)
float(5.75)
int(84)
float(1)
float(2.75)
float(3)
float(3)
float(4)
float(7.5)
float(6)
int(10)
int(31)
int(30)
int(20)
int(1069714)
float(42.5)
int(96)
float(94.5)
float(55.5)
float(4.75)
int(110)
int(10)
int(47)
int(30)
int(20)
float(1.75)
float(3.75)
int(43)
float(10.5)
int(33)
"#
    .as_bytes();
    super::Case::new(
        "ffi/native_abi.php",
        r#"<?php
// requires: ffi
// Exercise each ABI in both directions using the host compiler as the peer.
$directory = tempnam(sys_get_temp_dir(), 'ffi-abi-');
unlink($directory);
mkdir($directory);
$source = $directory . '/abi.c';
$darwin = PHP_OS_FAMILY === 'Darwin';
$library = $directory . ($darwin ? '/abi.dylib' : '/abi.so');
$header = <<<'C'
typedef struct { double n; int id; } Mixed;
typedef struct { float a, b, c; } Triple;
typedef struct { double a, b, c, d; } Quad;
typedef struct { long a, b, c; } Big;
typedef struct { float value; int tag; } Tagged;
typedef struct { float first; Tagged second; } Nested;
typedef union { double a; double b; } Number;
typedef Mixed (*Change)(Mixed, int);
typedef Big (*Expand)(Big, long);
typedef int (*Unary)(int);
typedef double (*Measure)(double, double, double, double, double, double, double, double, double, int);
Mixed mix(Mixed, double, int);
Triple triple(Triple, float);
Quad quad(Quad, double);
Big big(Big, long);
Nested nested(Nested, float);
Number number(Number);
int compose(Unary, Unary, int);
Mixed change(Change, Mixed);
Big expand(Expand, Big);
double measure(Measure);
long many(long, long, long, long, long, long, long, long, signed char, short, int, long);
double spill(double, double, double, double, double, double, double, Triple, double);
long words(long, long, long, long, long, long, long, long, Big);
double variadic_sum(int, ...);
C;

try {
    file_put_contents($source, $header . "\n" . <<<'C'
#include <stdarg.h>
Mixed mix(Mixed x, double d, int i) { x.n += d; x.id += i; return x; }
Triple triple(Triple x, float d) { x.b += d; return x; }
Quad quad(Quad x, double d) { x.c += d; return x; }
Big big(Big x, long d) { x.b += d; return x; }
Nested nested(Nested x, float d) {
    x.first += d; x.second.value -= d; x.second.tag += 1;
    return x;
}
Number number(Number x) { x.b *= 1.5; return x; }
int compose(Unary a, Unary b, int x) { return a(b(x)); }
Mixed change(Change cb, Mixed x) { return cb(x, 9); }
Big expand(Expand cb, Big x) { return cb(x, 27); }
double measure(Measure cb) { return cb(1, 2, 3, 4, 5, 6, 7, 8, 9.5, 10); }
long many(long a, long b, long c, long d, long e, long f, long g, long h,
          signed char i, short j, int k, long l) {
    return a+b+c+d+e+f+g+h+i+j+k+l;
}
double spill(double a, double b, double c, double d, double e, double f,
             double g, Triple h, double i) {
    return a+b+c+d+e+f+g+h.a+h.b+h.c+i;
}
long words(long a, long b, long c, long d, long e, long f, long g, long h, Big x) {
    return a+b+c+d+e+f+g+h+x.a+x.b+x.c;
}
double variadic_sum(int pairs, ...) {
    va_list args;
    va_start(args, pairs);
    double result = 0;
    for (int i=0; i<pairs; ++i) {
        result += va_arg(args, long);
        result += va_arg(args, double);
    }
    va_end(args);
    return result;
}
C);
    $flags = $darwin ? '-dynamiclib' : '-shared -fPIC';
    passthru('cc -O2 ' . $flags . ' -o ' . escapeshellarg($library) . ' ' . escapeshellarg($source), $status);
    if ($status !== 0) {
        throw new RuntimeException('C fixture compilation failed');
    }
    $ffi = FFI::cdef($header, $library);
    var_dump($ffi->type('Measure')->getPointerType()->getFuncABI());
    $m = $ffi->new('Mixed');
    $m->n = 3.5; $m->id = 101;
    $r = $ffi->mix($m, 2.25, -17);
    var_dump($r->n, $r->id);
    $t = $ffi->new('Triple');
    $t->a = 1; $t->b = 2; $t->c = 3;
    $r = $ffi->triple($t, 0.75);
    var_dump($r->a, $r->b, $r->c);
    $q = $ffi->new('Quad');
    $q->a = 3; $q->b = 4; $q->c = 5; $q->d = 6;
    $r = $ffi->quad($q, 2.5);
    var_dump($r->a, $r->b, $r->c, $r->d);
    $b = $ffi->new('Big');
    $b->a = 10; $b->b = 20; $b->c = 30;
    $r = $ffi->big($b, 11);
    var_dump($r->a, $r->b, $r->c, $b->b);
    var_dump($ffi->many(1,2,3,4,5,6,7,8,-21,-301,70000,1000000));
    var_dump($ffi->spill(1,2,3,4,5,6,7,$t,8.5), $ffi->words(1,2,3,4,5,6,7,8,$b));
    var_dump($ffi->variadic_sum(9,1,1.5,2,2.5,3,3.5,4,4.5,5,5.5,6,6.5,7,7.5,8,8.5,9,9.5));
    var_dump($ffi->measure(fn(...$numbers) => array_sum($numbers)));
    $r = $ffi->change(fn($x, $i) => $ffi->mix($x, 1.25, $i), $m);
    var_dump($r->n, $r->id);
    $r = $ffi->expand(fn($x, $i) => $ffi->big($x, $i), $b);
    var_dump($r->a, $r->b, $r->c, $b->b);
    $n = $ffi->new('Nested');
    $n->first = 1.5; $n->second->value = 4; $n->second->tag = 42;
    $r = $ffi->nested($n, 0.25);
    var_dump($r->first, $r->second->value, $r->second->tag);
    $u = $ffi->new('Number');
    $u->a = 7;
    var_dump($ffi->number($u)->b);
    $f = fn($x) => $ffi->compose(fn($i) => $i - 1, fn($i) => $i * 3, $x);
    var_dump($ffi->compose(fn($x) => $x + 10, $f, 8));
} finally {
    foreach (glob($directory . '/*') as $file) unlink($file);
    rmdir($directory);
}
"#,
    )
    .check(expected,0);
}
