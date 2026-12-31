#[test]
fn clone_ephemeron_ownership() {
    super::assert_php(
        r#"<?php
$map = new WeakMap;
$key = new stdClass;
$weak = WeakReference::create($key);
$map[$key] = $key;
$copy = clone $map;
unset($key);
gc_collect_cycles();
var_dump(count($map), count($copy), $weak->get() === null);
$key = new stdClass;
$weak = WeakReference::create($key);
$map[$key] = ['key' => $key];
$alias =& $map[$key];
unset($key);
gc_collect_cycles();
var_dump(count($map), $weak->get() === null);
unset($alias);
gc_collect_cycles();
var_dump(count($map), $weak->get() === null);
"#,
        b"int(0)\nint(0)\nbool(true)\nint(1)\nbool(false)\nint(0)\nbool(true)\n",
        0,
    );
}

#[test]
fn native_reference_locations() {
    super::assert_php(
        r#"<?php
$map = new WeakMap;
$keys = [new stdClass, new stdClass, new stdClass];
foreach ($keys as $i => $key) { $map[$key] = ['value' => $i]; }
$alias =& $map[$keys[2]];
unset($map[$keys[0]]);
for ($i = 0; $i < 24; $i++) {
    $key = new stdClass;
    $keys[] = $key;
    $map[$key] = $i;
}
$map[$keys[2]]['nested'] = 'written';
var_dump($alias);
$copy = clone $map;
$map[$keys[2]]['value'] = 'shared-reference';
var_dump($copy[$keys[2]]);
unset($map[$keys[2]]);
$map[$keys[2]] = 'new-entry';
$alias = 'detached';
var_dump($map[$keys[2]], $copy[$keys[2]]);
class WeakMapTypedSource { public int $value = 7; }
$typed = new WeakMapTypedSource;
$map[$keys[0]] = null;
$map[$keys[0]] =& $typed->value;
$map[$keys[0]] = '8';
var_dump($typed->value, $map[$keys[0]]);
try { $map[$keys[0]] = 'bad'; } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump($typed->value);
$map[$keys[0]] =& $typed->value;
++$map[$keys[0]];
var_dump($typed->value, $map[$keys[0]]);
$map[$keys[0]] += 2;
var_dump($typed->value, $map[$keys[0]]);
"#,
        r#"array(2) {
  ["value"]=>
  int(2)
  ["nested"]=>
  string(7) "written"
}
array(2) {
  ["value"]=>
  string(16) "shared-reference"
  ["nested"]=>
  string(7) "written"
}
string(9) "new-entry"
string(8) "detached"
int(7)
string(1) "8"
int(7)
int(8)
int(8)
int(8)
int(10)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn registered_map_lifetimes() {
    super::assert_php(
        super::shared::WEAKMAP_REGISTERED_MAP_LIFETIMES,
        r#"int(1)
int(1)
int(1)
bool(true)
int(0)
int(0)
int(0)
bool(true)
int(1)
int(1)
int(1)
int(1)
bool(true)
int(0)
int(0)
int(0)
bool(true)
int(1)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn replacement_cleanup_reentry() {
    super::assert_php(
        r#"<?php
$map = new WeakMap;
$key = new stdClass;
$other = new stdClass;
$map[$other] = 'other';
class WeakMapReenterValue {
    function __destruct() {
        global $map, $key, $other, $grown;
        echo "cleanup\n";
        var_dump($map[$key]);
        unset($map[$other]);
        $map[$key] = 'from-cleanup';
        for ($i = 0; $i < 24; $i++) {
            $grown[] = $k = new stdClass;
            $map[$k] = $i;
        }
    }
}
$map[$key] = new WeakMapReenterValue;
$map[$key] = 'replacement';
var_dump($map[$key], isset($map[$other]), count($map));
$alias =& $map[$key];
unset($map[$key]);
$map[$key] = 'new';
$alias = 'old-alias';
var_dump($map[$key], $alias);
"#,
        r#"cleanup
string(11) "replacement"
string(12) "from-cleanup"
bool(false)
int(25)
string(3) "new"
string(9) "old-alias"
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn warning_bucket_offsets() {
    super::assert_php(
        r#"<?php
function warning_bucket_offsets($compact) {
    echo $compact ? "compact\n" : "holes\n";
    $map = new WeakMap;
    $keys = [];
    for ($i = 0; $i < 8; $i++) {
        $keys[] = $key = new stdClass;
        $map[$key] = $i === 5 ? '!' : $i;
    }
    $extra = new stdClass;
    set_error_handler(function ($errno, $message) use ($map, $keys, $extra, $compact) {
        echo $message, "\n";
        unset($map[$keys[0]], $map[$keys[1]], $map[$keys[2]]);
        $map[$keys[5]] = 'callback';
        if ($compact) { $map[$extra] = 'new'; }
        return true;
    });
    var_dump(++$map[$keys[5]]);
    restore_error_handler();
    var_dump($map[$keys[5]], $map[$extra] ?? null, count($map));
}
warning_bucket_offsets(false);
warning_bucket_offsets(true);
"#,
        r#"holes
Increment on non-numeric string is deprecated, use str_increment() instead
string(1) "!"
string(1) "!"
NULL
int(5)
compact
Increment on non-numeric string is deprecated, use str_increment() instead
string(1) "!"
string(8) "callback"
string(1) "!"
int(6)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn warning_bucket_reuse() {
    super::assert_php(
        r#"<?php
function warning_bucket_reuse($mode) {
    echo $mode, "\n";
    $map = new WeakMap;
    $key = new stdClass;
    $other = new stdClass;
    $map[$key] = '!';
    if ($mode !== 'plain') {
        $alias =& $map[$key];
        if ($mode === 'sole-reference') { unset($alias); }
    }
    set_error_handler(function ($errno, $message) use ($map, $key, $other) {
        echo $message, "\n";
        unset($map[$key]);
        $map[$other] = 'new';
        return true;
    });
    var_dump(++$map[$key]);
    restore_error_handler();
    foreach ($map as $value) { var_dump($value); }
    if ($mode === 'shared-reference') { var_dump($alias); }
}
warning_bucket_reuse('plain');
warning_bucket_reuse('sole-reference');
warning_bucket_reuse('shared-reference');
"#,
        r#"plain
Increment on non-numeric string is deprecated, use str_increment() instead
string(1) "!"
string(1) "!"
sole-reference
Increment on non-numeric string is deprecated, use str_increment() instead
string(1) "!"
string(1) "!"
shared-reference
Increment on non-numeric string is deprecated, use str_increment() instead
string(1) "!"
string(3) "new"
string(1) "!"
"#
        .as_bytes(),
        0,
    );
}
