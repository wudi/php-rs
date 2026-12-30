<?php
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
