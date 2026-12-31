//! Observations from PHP 8.5 with the APCu 5.2.0 extension under -n.

#[test]
fn disabled_cli() {
    super::Case::new(
        "apcu/disabled_cli.php",
        r#"<?php
// Default CLI keeps APCu disabled unless apc.enable_cli=1.
var_dump(extension_loaded('apcu'));
var_dump(apcu_enabled());
var_dump(APC_LIST_ACTIVE, APC_LIST_DELETED, APC_ITER_KEY, APC_ITER_VALUE, APC_ITER_ALL);
var_dump(ini_get('apc.enabled'), ini_get('apc.enable_cli'), ini_get('apc.shm_size'));
var_dump(apcu_store('k', 'v'));
var_dump(apcu_fetch('k'));
var_dump(apcu_exists('k'));
var_dump(apcu_add('k', 'v'));
var_dump(apcu_delete('k'));
var_dump(apcu_inc('n'));
var_dump(apcu_cas('n', 0, 1));
var_dump(apcu_clear_cache());
try {
    new APCUIterator();
    echo "iterator constructed\n";
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
"#,
    )
    .check(
        r#"bool(true)
bool(false)
int(1)
int(2)
int(2)
int(4)
int(4294967295)
string(1) "1"
string(1) "0"
string(3) "32M"
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(false)
bool(true)
APC must be enabled to use APCUIterator
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn errors() {
    super::Case::new("apcu/errors.php", r#"<?php
var_dump(apcu_store(1, 'x'));
var_dump(apcu_fetch(1));
var_dump(apcu_exists([1]));
var_export(apcu_delete(['a', 0]));
echo "\n";
var_dump(apcu_store('r', fopen('php://memory', 'r')));
class Test {
    public bool $bool = false;
    public array $array = [];
}
$test = new Test;
apcu_store('foo', 'bar');
apcu_fetch('foo', $test->bool);
var_dump($test->bool);
try {
    apcu_fetch('foo', $test->array);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
"#)
        .ini("apc.enable_cli=1")
        .check(r#"
Warning: apcu_store(): apc_store expects key parameter to be a string or an array of key/value pairs. in Standard input code on line 2
bool(false)
bool(false)

Warning: apcu_exists(): apc_exists() expects a string or array of strings. in Standard input code on line 4
array(0) {
}

Warning: apcu_delete(): apc_delete() expects a string, array of strings, or APCIterator instance in Standard input code on line 5
array (
  0 => 'a',
  1 => 0,
)

Warning: apcu_store(): Cannot store resources in apcu cache in Standard input code on line 7
bool(false)
bool(true)
Cannot assign true to reference held by property Test::$array of type array
"#.as_bytes(), 0);
}

#[test]
fn inc_cas_entry() {
    super::Case::new(
        "apcu/inc_cas_entry.php",
        r#"<?php
var_dump(apcu_inc('n', 2));
var_dump(apcu_inc('n', 3));
var_dump(apcu_dec('n'));
$ok = false;
var_dump(apcu_inc('fresh', 1, $ok, 10), $ok);
var_dump(apcu_cas('n', 4, 10));
var_dump(apcu_cas('n', 4, 11));
var_dump(apcu_fetch('n'));
var_dump(apcu_cas('missing', 0, 1));
var_dump(apcu_entry('once', function ($key) { return $key . '!'; }));
var_dump(apcu_entry('once', function () { return 'nope'; }));
"#,
    )
    .ini("apc.enable_cli=1")
    .check(
        r#"int(2)
int(5)
int(4)
int(1)
bool(true)
bool(true)
bool(false)
int(10)
bool(false)
string(5) "once!"
string(5) "once!"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn iterator_info() {
    super::Case::new(
        "apcu/iterator_info.php",
        r#"<?php
apcu_clear_cache();
$it = new APCUIterator('/^key/');
for ($i = 0; $i < 5; $i++) {
    apcu_store("key$i", "value$i");
}
$keys = [];
foreach ($it as $key => $row) {
    $keys[$key] = $row['value'];
}
ksort($keys);
var_dump($keys);
var_dump($it->getTotalCount());
$info = apcu_cache_info(true);
var_dump(array_keys($info));
var_dump($info['memory_type'], $info['num_entries'] >= 5);
$key = apcu_key_info('key0');
var_dump(array_keys($key), $key['ttl']);
var_dump(array_keys(apcu_sma_info(true)));
try {
    serialize(new APCUIterator());
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
"#,
    )
    .ini("apc.enable_cli=1")
    .check(
        r#"array(5) {
  ["key0"]=>
  string(6) "value0"
  ["key1"]=>
  string(6) "value1"
  ["key2"]=>
  string(6) "value2"
  ["key3"]=>
  string(6) "value3"
  ["key4"]=>
  string(6) "value4"
}
int(5)
array(12) {
  [0]=>
  string(9) "num_slots"
  [1]=>
  string(3) "ttl"
  [2]=>
  string(8) "num_hits"
  [3]=>
  string(10) "num_misses"
  [4]=>
  string(11) "num_inserts"
  [5]=>
  string(11) "num_entries"
  [6]=>
  string(8) "cleanups"
  [7]=>
  string(16) "defragmentations"
  [8]=>
  string(8) "expunges"
  [9]=>
  string(10) "start_time"
  [10]=>
  string(8) "mem_size"
  [11]=>
  string(11) "memory_type"
}
string(4) "mmap"
bool(true)
array(7) {
  [0]=>
  string(4) "hits"
  [1]=>
  string(11) "access_time"
  [2]=>
  string(5) "mtime"
  [3]=>
  string(13) "creation_time"
  [4]=>
  string(13) "deletion_time"
  [5]=>
  string(3) "ttl"
  [6]=>
  string(4) "refs"
}
int(0)
array(3) {
  [0]=>
  string(7) "num_seg"
  [1]=>
  string(8) "seg_size"
  [2]=>
  string(9) "avail_mem"
}
Serialization of 'APCUIterator' is not allowed
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn nested_refs() {
    super::Case::new(
        "apcu/nested_refs.php",
        r#"<?php
$r = 1;
$a = ['x' => [1,2], 'y' => &$r, 'z' => 3];
apcu_store('a', $a);
echo json_encode(apcu_fetch('a')), "\n";
$b = ['outer' => ['inner' => [1], 'k' => 2], 'r' => &$r];
apcu_store('b', $b);
echo json_encode(apcu_fetch('b')), "\n";
$c = ['o' => ['p' => [1], 'q' => [2]], 'r' => &$r];
apcu_store('c', $c);
echo json_encode(apcu_fetch('c')), "\n";
$d = ['first' => ['deep' => ['leaf' => 1]], 'self' => null];
$d['self'] = &$d;
apcu_store('d', $d);
$got = apcu_fetch('d');
$got['first']['deep']['leaf'] = 2;
var_dump(array_keys($got), $got['self']['first']['deep']['leaf']);
"#,
    )
    .ini("apc.enable_cli=1")
    .check(
        r#"{"x":[1,2],"y":1,"z":3}
{"outer":{"inner":[1],"k":2},"r":1}
{"o":{"p":[1],"q":[2]},"r":1}
array(2) {
  [0]=>
  string(5) "first"
  [1]=>
  string(4) "self"
}
int(1)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn objects_refs() {
    super::Case::new(
        "apcu/objects_refs.php",
        r#"<?php
$obj = (object)['x' => 7];
var_dump(apcu_store('o', $obj));
$got = apcu_fetch('o');
var_dump($got->x);
$x = [];
$y = [];
$array = [&$x, &$x, &$y, &$y];
apcu_store('ary', $array);
$copy = apcu_fetch('ary');
$copy[0][1] = 'z';
var_dump($copy[1][1] === 'z');
var_dump($array[0] === []);
$a = [];
$a[] = &$a;
var_dump(apcu_store('cycle', $a));
$fetched = apcu_fetch('cycle');
var_dump(is_array($fetched));
"#,
    )
    .ini("apc.enable_cli=1")
    .check(
        r#"bool(true)
int(7)
bool(true)
bool(true)
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn preload() {
    super::Case::new(
        "apcu/preload.php",
        r#"<?php
var_dump(apcu_fetch('abc'));
var_dump(apcu_fetch('flag', $ok), $ok);
var_dump(apcu_exists('bad'));
"#,
    )
    .ini("apc.enable_cli=1")
    .ini("apc.preload_path=tests/cases/apcu/preload")
    .fixture("apcu/preload/abc.data", b"s:3:\"123\";\n")
    .fixture("apcu/preload/bad.data", b"garbage\n")
    .fixture("apcu/preload/flag.data", b"b:0;\n")
    .check(
        r#"string(3) "123"
bool(false)
bool(true)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn signatures() {
    super::Case::new(
        "apcu/signatures.php",
        r#"<?php
foreach ([
    'apcu_clear_cache',
    'apcu_cache_info',
    'apcu_key_info',
    'apcu_sma_info',
    'apcu_enabled',
    'apcu_store',
    'apcu_add',
    'apcu_inc',
    'apcu_dec',
    'apcu_cas',
    'apcu_fetch',
    'apcu_exists',
    'apcu_delete',
    'apcu_entry',
] as $fn) {
    $r = new ReflectionFunction($fn);
    echo $fn, ':', $r->getNumberOfParameters(), '/', $r->getNumberOfRequiredParameters(), "\n";
}
$c = new ReflectionClass('APCUIterator');
var_dump($c->implementsInterface('Iterator'));
foreach ($c->getMethods() as $m) {
    echo $m->getName(), "\n";
}
"#,
    )
    .check(
        r#"apcu_clear_cache:0/0
apcu_cache_info:1/0
apcu_key_info:1/1
apcu_sma_info:1/0
apcu_enabled:0/0
apcu_store:3/1
apcu_add:3/1
apcu_inc:4/1
apcu_dec:4/1
apcu_cas:3/3
apcu_fetch:2/1
apcu_exists:1/1
apcu_delete:1/1
apcu_entry:3/2
bool(true)
__construct
rewind
next
valid
key
current
getTotalHits
getTotalSize
getTotalCount
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn store_fetch() {
    super::Case::new(
        "apcu/store_fetch.php",
        r#"<?php
var_dump(apcu_enabled());
var_dump(apcu_store('s', 'hello'));
var_dump(apcu_fetch('s'));
var_dump(apcu_exists('s'));
var_dump(apcu_add('s', 'other'));
var_dump(apcu_fetch('s'));
var_dump(apcu_store(['a' => 1, 'b' => [2, 3]]));
var_dump(apcu_fetch(['a', 'b', 'missing']));
var_dump(apcu_store('k'));
var_dump(apcu_store('n', null));
var_dump(apcu_fetch('n'));
$ok = null;
var_dump(apcu_fetch('missing', $ok), $ok);
var_dump(apcu_delete('s'));
var_dump(apcu_exists('s'));
var_dump(apcu_delete(['n', 'nope']));
"#,
    )
    .ini("apc.enable_cli=1")
    .check(
        r#"bool(true)
bool(true)
string(5) "hello"
bool(true)
bool(false)
string(5) "hello"
array(0) {
}
array(2) {
  ["a"]=>
  int(1)
  ["b"]=>
  array(2) {
    [0]=>
    int(2)
    [1]=>
    int(3)
  }
}
bool(false)
bool(true)
NULL
bool(false)
bool(false)
bool(true)
bool(false)
array(1) {
  [0]=>
  string(4) "nope"
}
"#
        .as_bytes(),
        0,
    );
}
