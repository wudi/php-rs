#[test]
fn fileobject_include_path() {
    super::Case::new(
        "spl/fileobject_include_path.php",
        r#"<?php
// SplFileObject's third constructor argument resolves the path through
// include_path and reports the resolved path as the object's path.
$d = sys_get_temp_dir() . '/spl_inc_' . getmypid();
@mkdir($d . '/sub', 0777, true);
file_put_contents($d . '/sub/target.txt', "line\n");
chdir($d);
set_include_path('sub');
$f = new SplFileObject('target.txt', 'r', true);
var_dump(basename($f->getPath()), $f->getFilename(), basename(dirname($f->getPathname())));
var_dump($f->fgets());
try {
    new SplFileObject('missing.txt', 'r', true);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
unlink($d . '/sub/target.txt');
rmdir($d . '/sub');
rmdir($d);
"#,
    )
    .check(
        r#"string(3) "sub"
string(10) "target.txt"
string(1) "."
string(5) "line
"
SplFileObject::__construct(missing.txt): Failed to open stream: No such file or directory
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn filesystem_uninitialized_methods() {
    super::Case::new("spl/filesystem_uninitialized_methods.php", r#"<?php
class FileWithoutParent extends SplFileObject {
    public function __construct() {}
    public function marker() { echo "file marker\n"; }
}
class GlobWithoutParent extends GlobIterator {
    public function __construct() {}
    public function marker() { echo "glob marker\n"; }
}
foreach ([new FileWithoutParent(), new GlobWithoutParent(), new SplFileObject(__FILE__)] as $object) {
    foreach (['getPathname', 'marker'] as $method) {
        try {
            $object->$method();
        } catch (Throwable $error) {
            echo get_class($error), ': ', $error->getMessage(), "\n";
        }
    }
}
"#)
        .with_script()
        .check(r#"Error: The parent constructor was not called: the object is in an invalid state
Error: The parent constructor was not called: the object is in an invalid state
Error: The parent constructor was not called: the object is in an invalid state
Error: The parent constructor was not called: the object is in an invalid state
Error: Call to undefined method SplFileObject::marker()
"#.as_bytes(), 0);
}

#[test]
fn fputcsv_array_field_warning() {
    super::Case::new(
        "spl/fputcsv_array_field_warning.php",
        r#"<?php
// php_fputcsv converts each field with zval_try_get_string: an array field
// warns instead of silently becoming "Array".
$tmp = tempnam(sys_get_temp_dir(), 'csv');
$fo = new SplFileObject($tmp, 'w');
$fo->setCsvControl(escape: '');
$data = [1, 2, 'foo', [4, 5, 6], 1.3, null];
$fo->fputcsv($data);
var_dump($data);
unlink($tmp);
"#,
    )
    .check(
        r#"
Warning: Array to string conversion in Standard input code on line 8
array(6) {
  [0]=>
  int(1)
  [1]=>
  int(2)
  [2]=>
  string(3) "foo"
  [3]=>
  array(3) {
    [0]=>
    int(4)
    [1]=>
    int(5)
    [2]=>
    int(6)
  }
  [4]=>
  float(1.3)
  [5]=>
  NULL
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn gc_cycles() {
    super::Case::new("spl/gc_cycles.php", r#"<?php
// GC: cycles through the native SPL containers must be collected, so repeated
// rounds do not grow the heap. Absolute sizes differ from PHP, so the output
// reports the collected counts and whether the heap stays flat.
function storage() { $a = new SplObjectStorage(); $b = new SplObjectStorage(); $a->offsetSet($b); $b->offsetSet($a); return $a; }
function dllist() { $a = new SplDoublyLinkedList(); $b = new SplDoublyLinkedList(); $a->push($b); $b->push($a); return $a; }
function arrayobj() { $a = new ArrayObject(); $b = new ArrayObject(); $a['b'] = $b; $b['a'] = $a; return $a; }
function fixed() { $a = new SplFixedArray(1); $b = new SplFixedArray(1); $a[0] = $b; $b[0] = $a; return $a; }
function heap() { $a = new SplMaxHeap(); $b = new SplMaxHeap(); $a->insert($b); $b->insert($a); return $a; }

function run_round($f, $n) {
    for ($i = 0; $i < $n; $i++) {
        $x = $f();
        unset($x);
    }
    return gc_collect_cycles();
}

foreach (['storage', 'dllist', 'arrayobj', 'fixed', 'heap'] as $name) {
    run_round($name, 1);              // warm whatever allocates once
    run_round($name, 2000);           // and the buffers that only grow once
    gc_collect_cycles();
    $first = run_round($name, 200);
    $base = memory_get_usage();
    $second = run_round($name, 2000);
    $grew = memory_get_usage() - $base;
    echo "$name: collected $first + $second, ", $grew != 0 ? "grew $grew" : "stable", "\n";
}

// an object graph that mixes the containers still collects as one cycle
$a = new ArrayObject();
$s = new SplObjectStorage();
$d = new SplDoublyLinkedList();
$a['s'] = $s;
$s->offsetSet($d);
$d->push($a);
unset($a, $s, $d);
echo "mixed: ", gc_collect_cycles(), "\n";
"#)
        .check(r#"storage: collected 400 + 4000, stable
dllist: collected 400 + 4000, stable
arrayobj: collected 800 + 8000, stable
fixed: collected 400 + 4000, stable
heap: collected 400 + 4000, stable
mixed: 4
"#.as_bytes(), 0);
}

#[test]
fn get_resources_spl_streams() {
    super::Case::new("spl/get_resources_spl_streams.php", r#"<?php
// get_resources() lists SPL-owned streams, and fclose() refuses them
// (PHP_STREAM_FLAG_NO_FCLOSE).
$f = fopen('php://memory', 'r+');
var_dump(get_resources('stream-context') === get_resources('stream-context'));
$o = new SplFileObject(__FILE__);
$r = get_resources();
fclose(end($r));
var_dump($o->fgets());
try {
    get_resources('nope');
} catch (ValueError $e) {
    echo $e->getMessage(), "\n";
}
$before = count(get_resources());
unset($o);
var_dump(count(get_resources()) < $before);
$g = new GlobIterator(__DIR__ . '/*.abcdefghij');
fclose(end(get_resources()));
"#)
        .with_script()
        .check(r#"bool(true)

Warning: fclose(): cannot close the provided stream, as it must not be manually closed in @SCRIPT@ on line 8
string(6) "<?php
"
get_resources(): Argument #1 ($type) must be a valid resource type
bool(false)

Notice: Only variables should be passed by reference in @SCRIPT@ on line 19

Warning: fclose(): cannot close the provided stream, as it must not be manually closed in @SCRIPT@ on line 19
"#.as_bytes(), 0);
}

#[test]
fn glob_iterator_debuginfo_filename() {
    super::Case::new(
        "spl/glob_iterator_debuginfo_filename.php",
        r#"<?php
// spl_filesystem_object_get_file_name caches the computed name in
// intern->file_name, so a stat method on an empty glob iterator makes the
// fileName property appear in the dump.
$o = new GlobIterator(__DIR__ . '/*.abcdefghij');
var_dump($o->getBasename());
var_dump($o->getInode());
var_dump($o->__toString());
var_dump($o);
"#,
    )
    .with_script()
    .check(
        r#"string(0) ""
bool(false)
string(0) ""
object(GlobIterator)#@ID1@ (4) {
  ["pathName":"SplFileInfo":private]=>
  string(0) ""
  ["fileName":"SplFileInfo":private]=>
  string(0) ""
  ["glob":"DirectoryIterator":private]=>
  string(@LEN36@) "glob://@ROOT@/tests/cases/spl/*.abcdefghij"
  ["subPathName":"RecursiveDirectoryIterator":private]=>
  string(0) ""
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn reflection_new_instance_without_ctor() {
    super::Case::new(
        "spl/reflection_new_instance_without_ctor.php",
        r#"<?php
// ReflectionClass::newInstanceWithoutConstructor leaves the native state
// unset; SplFileObject and GlobIterator report that as "not initialized".
$rc = new ReflectionClass(RecursiveIteratorIterator::class);
$it = $rc->newInstanceWithoutConstructor();
try {
    foreach ($it as $v) {}
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

$in = (new ReflectionClass(GlobIterator::class))->newInstanceWithoutConstructor();
try {
    count($in);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

$f = (new ReflectionClass(SplFileObject::class))->newInstanceWithoutConstructor();
(new ReflectionMethod(SplFileObject::class, "setFlags"))->invoke($f, SplFileObject::READ_AHEAD);
try {
    $f->next();
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

// SplFileObject and GlobIterator install the handler set with clone_obj NULL
$fo = new SplFileObject(__FILE__);
var_dump((new ReflectionObject($fo))->isCloneable());
var_dump((new ReflectionClass(SplFileInfo::class))->isCloneable());
var_dump((new ReflectionClass(ArrayObject::class))->isCloneable());
try {
    clone $fo;
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
"#,
    )
    .with_script()
    .check(
        r#"Object is not initialized
GlobIterator is not initialized
The parent constructor was not called: the object is in an invalid state
bool(false)
bool(true)
bool(true)
Trying to clone an uncloneable object of class SplFileObject
"#
        .as_bytes(),
        0,
    );
}
