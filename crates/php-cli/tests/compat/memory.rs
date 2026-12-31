#[test]
fn array_fill_presize() {
    super::Case::new("memory/array_fill_presize.php", r#"<?php
// array_fill pre-sizes its whole bucket table before storing anything
// (array.c array_finit_size_packed/_mixed -> hash_real_finit_*), so the
// limit is checked against that one request and the builtin aborts on entry,
// not after millions of inserts. The figure is HT_SIZE_EX: nTableSize rounded
// up to a power of two, 40 bytes per mixed Bucket + hash slot (16777224 for a
// packed table: 16 per zval + the 8-byte hash slot array).
ini_set('memory_limit', '10M');
var_dump(array_fill(-1, 1024 * 1024, 'x'));
"#)
        .with_script()
        .check(r#"
Fatal error: Allowed memory size of 10485760 bytes exhausted (tried to allocate 41943040 bytes) in @SCRIPT@ on line 9
Stack trace:
#0 @SCRIPT@(9): array_fill(-1, 1048576, 'x')
#1 {main}
"#.as_bytes(), 255);
}

#[test]
fn array_pad_presize() {
    super::Case::new("memory/array_pad_presize.php", r#"<?php
// array_pad pre-sizes the result table (array.c:4895) and the packed/mixed
// choice follows the first insert: a negative size pads first, so a fresh
// table turns packed; a positive one copies a mixed input first, so it stays
// mixed and names 40 bytes per Bucket.
ini_set('memory_limit', '10M');
var_dump(array_pad(['a' => 1], 1024 * 1024, 0));
"#)
        .with_script()
        .check(r#"
Fatal error: Allowed memory size of 10485760 bytes exhausted (tried to allocate 41943040 bytes) in @SCRIPT@ on line 7
Stack trace:
#0 @SCRIPT@(7): array_pad(Array, 1048576, 0)
#1 {main}
"#.as_bytes(), 255);
}

#[test]
fn chunk_split_huge_request() {
    super::Case::new("memory/chunk_split_huge_request.php", r#"<?php
// chunk_split's whole result is requested in one string_safe_falloc:
// 100M + 100M of payload plus the string header, page-aligned. The
// rounding follows REAL_PAGE_SIZE (4 KiB on Linux, 16 KiB on Apple silicon).
ini_set('memory_limit', '128M');
$s = str_repeat('a', 100 * 1024 * 1024);
echo "built\n";
var_dump(chunk_split($s, 1024 * 1024 * 1024, $s));
"#)
        .with_script()
        .check(r#"built

Fatal error: Allowed memory size of 134217728 bytes exhausted (tried to allocate 209731584 bytes) in @SCRIPT@ on line 8
Stack trace:
#0 @SCRIPT@(8): chunk_split('aaaaaaaaaaaaaaa...', 1073741824, 'aaaaaaaaaaaaaaa...')
#1 {main}
"#.as_bytes(), 255);
}

#[test]
fn declared_append_limit() {
    super::Case::new("memory/declared_append_limit.php", r#"<?php
ini_set('memory_limit', '8M');
class LimitedStore { public array $items = []; }
$o = new LimitedStore;
echo "start\n";
for ($i = 0; $i < 2000000; ++$i) {
    $o->items[] = $i;
}
echo "unreachable\n";
"#)
        .with_script()
        .check(r#"start

Fatal error: Allowed memory size of 8388608 bytes exhausted (tried to allocate 4194304 bytes) in @SCRIPT@ on line 7
Stack trace:
#0 {main}
"#.as_bytes(), 255);
}

#[test]
fn fast_replacement_limit() {
    super::Case::new("memory/fast_replacement_limit.php", r#"<?php
// The arguments fit in the frameless call but the expanded result does not
// fit in the request budget. Preserve the allocation size and caller trace.
ini_set('memory_limit', '16M');
echo strlen(str_replace('a', str_repeat('b', 640), str_repeat('a', 48000)));
"#)
        .with_script()
        .check(r#"
Fatal error: Allowed memory size of 16777216 bytes exhausted (tried to allocate 30736384 bytes) in @SCRIPT@ on line 5
Stack trace:
#0 {main}
"#.as_bytes(), 255);
}

#[test]
fn fatal() {
    super::Case::new("memory/fatal.php", r#"<?php
// The limit check fires on the allocation that cannot fit, with the exact
// "(tried to allocate N bytes)" figure, at the allocating opcode.
ini_set('memory_limit', '8M');
$a = str_repeat("x", 20 * 1024 * 1024);
echo "unreachable\n";
"#)
        .with_script()
        .check(r#"
Fatal error: Allowed memory size of 8388608 bytes exhausted (tried to allocate 20987904 bytes) in @SCRIPT@ on line 5
Stack trace:
#0 @SCRIPT@(5): str_repeat('x', 20971520)
#1 {main}
"#.as_bytes(), 255);
}

#[test]
fn first_output() {
    super::Case::new(
        "memory/first_output.php",
        r#"<?php
// The default content type is retained once, when the first output sends headers.
$before = memory_get_usage();
echo "first\n";
$sent = memory_get_usage();
echo "second\n";
$again = memory_get_usage();
var_dump($sent > $before, $again === $sent, headers_sent(), headers_list());
"#,
    )
    .with_script()
    .check(
        b"first\nsecond\nbool(true)\nbool(true)\nbool(true)\narray(0) {\n}\n",
        0,
    );
}

#[test]
fn fused_scalar_limit() {
    super::Case::new("memory/fused_scalar_limit.php", r#"<?php
// The second invocation has the same argument layout as the first.
// Its allocation failure must still report the call site and stop execution.
ini_set('memory_limit', '8M');
function allocationInsideCall($n) {
    echo json_encode(func_get_args()), "\n";
    return strlen(str_repeat('z', $n));
}
foreach ([8, 12 * 1024 * 1024] as $n) {
    echo allocationInsideCall($n, 32), "\n";
}
echo "unreachable\n";
"#)
        .with_script()
        .check(r#"[8,32]
8
[12582912,32]

Fatal error: Allowed memory size of 8388608 bytes exhausted (tried to allocate 12599296 bytes) in @SCRIPT@ on line 7
Stack trace:
#0 @SCRIPT@(7): str_repeat('z', 12582912)
#1 {main}
"#.as_bytes(), 255);
}

#[test]
fn gc_ini_sync() {
    super::Case::new(
        "memory/gc_ini_sync.php",
        r#"<?php
// gc_enable()/gc_disable() go through the GC setting, so
// ini_get() follows them; ini_set() parses the value like
// ini_parse_bool (builtin_functions.c:186).
gc_disable();
var_dump(gc_enabled(), ini_get('zend.enable_gc'));
gc_enable();
var_dump(gc_enabled(), ini_get('zend.enable_gc'));
ini_set('zend.enable_gc', '0');
var_dump(gc_enabled(), ini_get('zend.enable_gc'));
ini_set('zend.enable_gc', 'off');
var_dump(gc_enabled());
ini_set('zend.enable_gc', 'on');
var_dump(gc_enabled());
ini_set('zend.enable_gc', '1');
var_dump(gc_enabled(), ini_get('zend.enable_gc'));
"#,
    )
    .with_script()
    .check(
        r#"bool(false)
string(1) "0"
bool(true)
string(1) "1"
bool(false)
string(1) "0"
bool(false)
bool(true)
bool(true)
string(1) "1"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn just_fits() {
    super::Case::new("memory/just_fits.php", r#"<?php
// The huge-mapping request is page aligned: 6291000 bytes rounds to 6291456
// and fits the 8M limit, 6291456 rounds to 6307840 and does not.
ini_set('memory_limit', '8M');
$a = str_repeat("x", 6291000);
echo strlen($a), "\n";
unset($a);
$b = str_repeat("x", 6291456);
echo "unreachable\n";
"#)
        .with_script()
        .check(r#"6291000

Fatal error: Allowed memory size of 8388608 bytes exhausted (tried to allocate 6307840 bytes) in @SCRIPT@ on line 8
Stack trace:
#0 @SCRIPT@(8): str_repeat('x', 6291456)
#1 {main}
"#.as_bytes(), 255);
}

#[test]
fn lower_below_usage() {
    super::Case::new("memory/lower_below_usage.php", r#"<?php
// lowering the limit below the live heap warns and fails, leaving the old
// value in place; the request continues
ini_set('memory_limit', '64M');
$a = str_repeat("x", 2 * 1024 * 1024);
var_dump(ini_set('memory_limit', '1M'));
var_dump(ini_get('memory_limit'));
echo strlen($a), "\n";
"#)
        .with_script()
        .check(r#"
Warning: Failed to set memory limit to 1048576 bytes (Current memory usage is 4210688 bytes) in @SCRIPT@ on line 6
bool(false)
string(3) "64M"
2097152
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-curl")]
#[test]
fn native_gc_curl() {
    super::Case::new("memory/native_gc_curl.php", r#"<?php
// requires: curl
function probe($name, $make) {
    gc_collect_cycles();
    $o = $make();
    $w = WeakReference::create($o);
    unset($o);
    echo $name, ': ', gc_collect_cycles(), ' ', $w->get() === null ? 'dead' : 'alive', "\n";
}
probe('private', function () {
    $c = curl_init(); curl_setopt($c, CURLOPT_PRIVATE, $c); return $c;
});
probe('callback', function () {
    $c = curl_init(); curl_setopt($c, CURLOPT_WRITEFUNCTION, function () use ($c) {}); return $c;
});
probe('multi', function () {
    $m = curl_multi_init(); $c = curl_init(); curl_multi_add_handle($m, $c);
    curl_setopt($c, CURLOPT_PRIVATE, $m); return $m;
});
// Reachability and duplicate edges: do not collect a live handle's callbacks.
$c = curl_init();
$o = new stdClass; $o->c = $c;
$f = function () use ($o) {};
curl_setopt($c, CURLOPT_WRITEFUNCTION, $f);
curl_setopt($c, CURLOPT_HEADERFUNCTION, $f);
$w = WeakReference::create($o);
unset($o, $f);
var_dump(gc_collect_cycles(), $w->get() !== null);
unset($c);
var_dump(gc_collect_cycles(), $w->get() === null);
"#)
        .with_script()
        .check(b"private: 1 dead\ncallback: 2 dead\nmulti: 2 dead\nint(0)\nbool(true)\nint(3)\nbool(true)\n", 0);
}

#[cfg(feature = "ext-sqlite3")]
#[test]
fn native_gc_opaque() {
    super::Case::new(
        "memory/native_gc_opaque.php",
        r#"<?php
// requires: sqlite3
// These upstream handlers expose no native edges to get_gc. Keep their
// observable behaviour; the request boundary must still release their state.
gc_collect_cycles();
$d = new SQLite3(':memory:');
$s = $d->prepare('SELECT :x');
$x = [$s]; $s->bindParam(':x', $x);
$w = WeakReference::create($s);
unset($d, $s, $x);
var_dump(gc_collect_cycles(), $w->get() !== null);
#[AllowDynamicProperties]
class Period extends DatePeriod {}
$p = new Period(new DateTime('2020-01-01'), new DateInterval('P1D'), 2);
$it = $p->getIterator(); $p->it = $it;
$w = WeakReference::create($p);
unset($p, $it);
var_dump(gc_collect_cycles(), $w->get() !== null);
"#,
    )
    .with_script()
    .check(b"int(0)\nbool(true)\nint(0)\nbool(true)\n", 0);
}

#[test]
fn native_gc_reflection() {
    super::Case::new(
        "memory/native_gc_reflection.php",
        r#"<?php
$x = new stdClass;
$f = function () use ($x) {};
$x->r = new ReflectionFunction($f);
$w = WeakReference::create($x);
unset($x, $f);
var_dump(gc_collect_cycles(), $w->get() === null);
"#,
    )
    .with_script()
    .check(b"int(3)\nbool(true)\n", 0);
}

#[cfg(feature = "ext-sqlite3")]
#[test]
fn native_gc_sqlite() {
    super::Case::new(
        "memory/native_gc_sqlite.php",
        r#"<?php
// requires: sqlite3
function probe($kind) {
    $d = new SQLite3(':memory:');
    $callback = function () use ($d) { return 0; };
    if ($kind === 'function') $d->createFunction('f', $callback);
    if ($kind === 'authorizer') $d->setAuthorizer($callback);
    if ($kind === 'collation') $d->createCollation('c', $callback);
    $w = WeakReference::create($d);
    unset($d, $callback);
    echo $kind, ': ', gc_collect_cycles(), "\n";
    var_dump($w->get() === null);
}
probe('function'); probe('authorizer'); probe('collation');
// Result objects must retain a prepared statement, including its PHP identity.
$d = new SQLite3(':memory:');
$s = $d->prepare('select 42');
$w = WeakReference::create($s);
$a = $s->execute(); $b = $s->execute();
unset($s);
gc_collect_cycles();
var_dump($w->get() !== null, $a->fetchArray(SQLITE3_NUM), $b->fetchArray(SQLITE3_NUM));
unset($a); gc_collect_cycles(); var_dump($w->get() !== null);
unset($b); gc_collect_cycles(); var_dump($w->get() === null);
"#,
    )
    .with_script()
    .check(
        r#"function: 2
bool(true)
authorizer: 2
bool(true)
collation: 2
bool(true)
bool(true)
array(1) {
  [0]=>
  int(42)
}
bool(false)
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn nested_trace() {
    super::Case::new("memory/nested_trace.php", r#"<?php
// The fatal error's trace shows the frames above the allocating builtin.
function f($n) {
    return str_repeat("x", $n);
}
function g() {
    return f(20 * 1024 * 1024);
}
ini_set('memory_limit', '8M');
$z = g();
"#)
        .with_script()
        .check(r#"
Fatal error: Allowed memory size of 8388608 bytes exhausted (tried to allocate 20987904 bytes) in @SCRIPT@ on line 4
Stack trace:
#0 @SCRIPT@(4): str_repeat('x', 20971520)
#1 {main}
"#.as_bytes(), 255);
}

#[test]
fn no_backtrace() {
    super::Case::new("memory/no_backtrace.php", r#"<?php
// fatal_error_backtraces=0 drops the "Stack trace" block from the fatal error
ini_set('fatal_error_backtraces', '0');
ini_set('memory_limit', '8M');
$a = str_repeat("x", 20 * 1024 * 1024);
"#)
        .with_script()
        .check(b"\nFatal error: Allowed memory size of 8388608 bytes exhausted (tried to allocate 20987904 bytes) in @SCRIPT@ on line 5\n", 255);
}

#[test]
fn object_churn() {
    super::Case::new(
        "memory/object_churn.php",
        r#"<?php
// A discarded object is freed at once: churning them must not grow the heap.
// The NEW op's LIVE_NEW range is static per op array; recording it on the
// frame once per execution leaked 8 bytes per `new`. Measured inside the
// churning frame (the live range dies with it) and generously bounded: the
// leak was megabytes, the one-time class/allocator setup is a few KB.

// no constructor: NEW jumps straight over the DO_FCALL
$b = memory_get_usage();
for ($i = 0; $i < 200000; $i++) { $x = new stdClass; }
printf("no ctor: %d\n", memory_get_usage() - $b < 65536);

// a constructor argument list is inside the live range too
class C { public function __construct(public $v) {} }
$b = memory_get_usage();
for ($i = 0; $i < 200000; $i++) { $x = new C($i); }
printf("ctor: %d\n", memory_get_usage() - $b < 65536);

// an exception thrown from a constructor releases the unfinished object
class D { public function __construct() { throw new Exception("x"); } }
$b = memory_get_usage();
for ($i = 0; $i < 100000; $i++) { try { new D; } catch (Exception $e) {} }
printf("ctor throw: %d\n", memory_get_usage() - $b < 65536);
"#,
    )
    .with_script()
    .check(b"no ctor: 1\nctor: 1\nctor throw: 1\n", 0);
}

#[test]
fn oom_report_includes_header() {
    super::Case::new("memory/oom_report_includes_header.php", r#"<?php
// A huge string allocation is reported page-aligned with the string
// header included: 16 MiB of payload rounds up one page (4 KiB on Linux,
// 16 KiB on Apple silicon), never the bare power-of-two payload.
ini_set('memory_limit', '8M');
// the fatal's stack trace differs between reference builds; keep it off
ini_set('fatal_error_backtraces', '0');
$s = str_repeat('a', 1024 * 1024);
var_dump(str_split($s, 1));
"#)
        .with_script()
        .check(b"\nFatal error: Allowed memory size of 8388608 bytes exhausted (tried to allocate 16793600 bytes) in @SCRIPT@ on line 9\n", 255);
}

#[test]
fn overflow_in_loop() {
    super::Case::new("memory/overflow_in_loop.php", r#"<?php
// Small allocations only trip the limit when a new chunk is needed, and the
// reported size is the page run the allocator asked for.
ini_set('memory_limit', '3M');
$keep = [];
for ($i = 0; $i < 100; $i++) {
    $keep[] = str_repeat("x", 100000);
}
echo "unreachable\n";
"#)
        .with_script()
        .check(r#"
Fatal error: Allowed memory size of 3145728 bytes exhausted (tried to allocate 2097152 bytes) in @SCRIPT@ on line 7
Stack trace:
#0 @SCRIPT@(7): str_repeat('x', 100000)
#1 {main}
"#.as_bytes(), 255);
}

#[test]
fn pending_oom_jump() {
    super::Case::new("memory/pending_oom_jump.php", r#"<?php
// VM_SET_OPCODE checks a queued OOM on every taken jump, so the loop
// body and the following output are never reached after the concat trips.
ini_set('memory_limit', '8M');
$a = str_repeat('a', 3 * 1024 * 1024);
$b = $a . $a;
while (true) {
    echo "loop\n";
    break;
}
echo "after\n";
"#)
        .with_script()
        .check(r#"
Fatal error: Allowed memory size of 8388608 bytes exhausted (tried to allocate 6307840 bytes) in @SCRIPT@ on line 5
Stack trace:
#0 {main}
"#.as_bytes(), 255);
}

#[test]
fn raise_limit() {
    super::Case::new(
        "memory/raise_limit.php",
        r#"<?php
// raising the limit takes effect immediately: this allocation fits under 64M
// but not under the 8M set first
ini_set('memory_limit', '8M');
ini_set('memory_limit', '64M');
$a = str_repeat("x", 20 * 1024 * 1024);
echo strlen($a), "\n";
var_dump(ini_get('memory_limit'));
"#,
    )
    .with_script()
    .check(b"20971520\nstring(3) \"64M\"\n", 0);
}

#[test]
fn range_presize() {
    super::Case::new("memory/range_presize.php", r#"<?php
// range pre-sizes a packed table (array.c RANGE_CHECK_*_INIT_ARRAY), so the
// abort names the power-of-two-rounded table, not a Vec doubling.
ini_set('memory_limit', '10M');
var_dump(range(0, 1024 * 1024));
"#)
        .with_script()
        .check(r#"
Fatal error: Allowed memory size of 10485760 bytes exhausted (tried to allocate 33570816 bytes) in @SCRIPT@ on line 5
Stack trace:
#0 @SCRIPT@(5): range(0, 1048576)
#1 {main}
"#.as_bytes(), 255);
}

#[test]
fn replacement_count() {
    super::Case::new("memory/replacement_count.php", r#"<?php
// A multi-byte search counts replacements only after reserving the result.
// A failed allocation leaves the count from earlier rules visible at shutdown.
ini_set('memory_limit', '16M');
register_shutdown_function(function () {
    global $count;
    var_dump($count);
});
$count = -1;
$subject = 'x' . str_repeat('a', 1024 * 1024);
str_replace(['x', 'aa'], ['y', str_repeat('b', 64)], $subject, $count);
"#)
        .with_script()
        .check(r#"
Fatal error: Allowed memory size of 16777216 bytes exhausted (tried to allocate 33570816 bytes) in @SCRIPT@ on line 11
Stack trace:
#0 @SCRIPT@(11): str_replace(Array, Array, 'xaaaaaaaaaaaaaa...', 1)
#1 {main}
int(1)
"#.as_bytes(), 255);
}

#[test]
fn request_accounting() {
    super::Case::new(
        "memory/request_accounting.php",
        super::shared::MEMORY_REQUEST_ACCOUNTING,
    )
    .with_script()
    .check(b"128M 1 1 1\n32M 1 1 1\n128M 1 1 1\n", 0);
}

#[test]
fn shutdown_destructor_oom() {
    super::Case::new("memory/shutdown_destructor_oom.php", r#"<?php
// A destructor that runs at request shutdown can still trip memory_limit:
// PHP checks the delayed OOM at every opcode, so the fatal aborts shutdown.
ini_set('memory_limit', '16M');
class a
{
    function __destruct()
    {
        $x = str_repeat("x", 20 * 1024 * 1024);
    }
}
$a = new a;
"#)
        .with_script()
        .check(r#"
Fatal error: Allowed memory size of 16777216 bytes exhausted (tried to allocate 20987904 bytes) in @SCRIPT@ on line 9
Stack trace:
#0 @SCRIPT@(9): str_repeat('x', 20971520)
#1 {main}
"#.as_bytes(), 255);
}

#[test]
fn shutdown_gc_oom() {
    super::Case::new(
        "memory/shutdown_gc_oom.php",
        r#"<?php
// The collector's own bookkeeping must not trip a second memory_limit fatal
// while a shutdown function runs after the main script's delayed OOM.
register_shutdown_function(function () {
    $a = new stdClass();
    $a->self = $a;
    unset($a);
    gc_collect_cycles();
    echo "only one fatal\n";
});
$a = str_repeat('a', 3 * 1024 * 1024);
$b = $a . $a;
echo "done\n";
"#,
    )
    .with_script()
    .check(b"done\nonly one fatal\n", 0);
}

#[test]
fn string_transfer() {
    super::Case::new(
        "memory/string_transfer.php",
        r#"<?php
// A builtin returning an owned byte vector transfers its payload to the string.
$source = str_repeat('x', 1024 * 1024);
echo "ready\n";
$before = memory_get_usage();
$reversed = strrev($source);
$live = memory_get_usage();
unset($reversed);
$after = memory_get_usage();
var_dump($live - $before >= strlen($source), $after === $before);
"#,
    )
    .with_script()
    .check(b"ready\nbool(true)\nbool(true)\n", 0);
}

#[test]
fn unlimited() {
    super::Case::new("memory/unlimited.php", r#"<?php
// memory_limit = -1 disables the check entirely
ini_set('memory_limit', '-1');
$a = str_repeat("y", 20 * 1024 * 1024);
echo strlen($a), "\n";
echo ini_get('memory_limit'), "\n";
// and it can be put back afterwards
var_dump(ini_set('memory_limit', '8M'));
var_dump(ini_get('memory_limit'));
"#)
        .with_script()
        .check(r#"20971520
-1

Warning: Failed to set memory limit to 8388608 bytes (Current memory usage is 23085056 bytes) in @SCRIPT@ on line 8
bool(false)
string(2) "-1"
"#.as_bytes(), 0);
}

#[test]
fn usage() {
    super::Case::new(
        "memory/usage.php",
        r#"<?php
// The reported figures share the reference's units: the real usage is always
// whole chunks, the plain one counts what PHP asked for.
$base = memory_get_usage();
printf("base>0: %d\n", $base > 0);
printf("base<2M: %d\n", $base < 2 * 1024 * 1024);
printf("real=2M: %d\n", memory_get_usage(true) === 2 * 1024 * 1024);
printf("peak>=base: %d\n", memory_get_peak_usage() >= $base);
printf("peakreal=2M: %d\n", memory_get_peak_usage(true) === 2 * 1024 * 1024);

$s = str_repeat("x", 1024 * 1024);
$grown = memory_get_usage() - $base;
// one 1 MB string plus bookkeeping: 1M rounded up to a page plus the
// string header
printf("grew in range: %d\n", $grown >= 1024 * 1024 && $grown < 1100 * 1024);
printf("real still 2M: %d\n", memory_get_usage(true) === 2 * 1024 * 1024);
printf("peak tracks: %d\n", memory_get_peak_usage() >= $base + $grown);

unset($s);
printf("back to base: %d\n", memory_get_usage() === $base);

// memory_reset_peak_usage drops the peak to the current usage
$a = str_repeat("y", 1024 * 1024);
unset($a);
memory_reset_peak_usage();
printf("peak reset: %d\n", memory_get_peak_usage() === memory_get_usage());

// crossing into a second chunk doubles the real usage
$big = str_repeat("z", 2 * 1024 * 1024);
printf("real 4M: %d\n", memory_get_usage(true) === 4 * 1024 * 1024);
printf("plain >2M: %d\n", memory_get_usage() > 2 * 1024 * 1024);
"#,
    )
    .with_script()
    .check(
        r#"base>0: 1
base<2M: 1
real=2M: 1
peak>=base: 1
peakreal=2M: 1
grew in range: 1
real still 2M: 1
peak tracks: 1
back to base: 0
peak reset: 1
real 4M: 0
plain >2M: 1
"#
        .as_bytes(),
        0,
    );
}
