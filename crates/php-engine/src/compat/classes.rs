#[test]
fn declared_interfaces_unique() {
    super::assert_php(
        r#"<?php
// get_declared_interfaces() walks EG(class_table), so every interface appears
// once. php-rs also carries the reference build's MINIT registry, and a
// builtin interface that enters class_order when a class first needs it used
// to be reported a second time.
$early = count(get_declared_interfaces());
class C implements Countable, ArrayAccess {
    public function count(): int { return 0; }
    public function offsetExists($o): bool { return false; }
    public function offsetGet($o): mixed { return null; }
    public function offsetSet($o, $v): void {}
    public function offsetUnset($o): void {}
}
$late = get_declared_interfaces();
var_dump(count($late) - $early);
$dups = array_filter(array_count_values($late), fn($n) => $n > 1);
var_dump($dups);
var_dump(in_array('Countable', $late, true));
"#,
        b"int(0)\narray(0) {\n}\nbool(true)\n",
        0,
    );
}

#[test]
fn fused_property_add() {
    super::assert_php(
        r#"<?php
class FusedPropertyBox {
    public $value = 3;
}

$box = new FusedPropertyBox;
$sum = 0;
for ($i = 0; $i < 3; $i++) {
    $sum = $sum + $box->value;
}

$box->value = 4;
$property_ref =& $box->value;
$property_ref = 5;
$ref_sum = 0;
$ref_sum = $ref_sum + $box->value;

unset($box->value);
set_error_handler(function ($code, $message) {
    echo $code, ':', $message, "\n";
});
$missing_sum = 0;
$missing_sum = $missing_sum + $box->value;
restore_error_handler();

var_export([$sum, $ref_sum, $missing_sum]);
"#,
        b"2:Undefined property: FusedPropertyBox::$value\narray (\n  0 => 9,\n  1 => 5,\n  2 => 0,\n)",
        0,
    );
}

#[test]
fn inherited_interface_order() {
    super::assert_php(
        r#"<?php
interface First {}
interface Second {}
interface Third {}
interface Fourth {}
class_alias(First::class, 'FirstAlias');

class Base implements FirstAlias, Second {}
class Inherited extends Base {}
class Extended extends Base implements Third, Fourth {}
class ExtendedInherited extends Extended {}

foreach ([Base::class, Inherited::class, Extended::class, ExtendedInherited::class] as $class) {
    echo $class, ': ', implode(', ', class_implements($class)), "\n";
}
var_dump(new ExtendedInherited() instanceof FirstAlias);
"#,
        r#"Base: First, Second
Inherited: Second, First
Extended: First, Second, Third, Fourth
ExtendedInherited: Fourth, Third, Second, First
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-mysqli")]
#[test]
fn mysqli_closed_status() {
    super::assert_php(
        r#"<?php
// A failed constructor leaves MYSQLI_RESOURCE unset in PHP, so both
// close() and query() report "already closed", not "not fully initialized".
mysqli_report(MYSQLI_REPORT_OFF);
$c = @new mysqli('!!! invalid host !!!', 'root', '', 'test', 1);
foreach (['close', 'query'] as $m) {
    try {
        $m === 'query' ? $c->query('SELECT 1') : $c->close();
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}
"#,
        b"mysqli object is already closed\nmysqli object is already closed\n",
        0,
    );
}

#[cfg(feature = "ext-mysqli")]
#[test]
fn mysqli_driver_props() {
    super::assert_php(
        r#"<?php
// mysqli_object_get_debug_info is only wired to get_debug_info, so the virtual
// property table appears in var_dump but get_object_vars/json/(array) see the
// declared slots alone.
$d = new mysqli_driver();
var_dump(array_keys(get_object_vars($d)));
var_dump(array_keys((array) $d));
echo json_encode($d), "\n";
var_export($d);
echo "\n";
var_dump($d);
$d->report_mode = 7;
var_dump(array_keys(get_object_vars($d)));
var_dump($d);
"#,
        r#"array(1) {
  [0]=>
  string(11) "report_mode"
}
array(1) {
  [0]=>
  string(11) "report_mode"
}
{"report_mode":0}
\mysqli_driver::__set_state(array(
   'report_mode' => 0,
))
object(mysqli_driver)#1 (3) {
  ["client_info"]=>
  string(18) "mysqlnd 8.5.14-dev"
  ["client_version"]=>
  int(80514)
  ["report_mode"]=>
  int(3)
}
array(1) {
  [0]=>
  string(11) "report_mode"
}
object(mysqli_driver)#1 (3) {
  ["client_info"]=>
  string(18) "mysqlnd 8.5.14-dev"
  ["client_version"]=>
  int(80514)
  ["report_mode"]=>
  int(7)
}
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-mysqli")]
#[test]
fn mysqli_stats_types() {
    super::assert_php(
        r#"<?php
// mysqlnd_fill_stats_hash formats every counter with snprintf("%" PRIu64)
// and add_assoc_string_ex, so the values are decimal strings, not ints.
$s = mysqli_get_client_stats();
var_dump(is_array($s), count($s));
var_dump($s['bytes_sent'], $s['proto_binary_fetched_null']);
foreach ($s as $k => $v) {
    if (!is_string($v)) {
        printf("%s is %s\n", $k, gettype($v));
    }
}
$l = mysqli_init();
$c = mysqli_get_connection_stats($l);
var_dump($c === $s, $c['bytes_received']);
echo "done\n";
"#,
        r#"bool(true)
int(163)
string(1) "0"
string(1) "0"

Fatal error: Uncaught Error: mysqli object is not fully initialized in /case.php:13
Stack trace:
#0 /case.php(13): mysqli_get_connection_stats(Object(mysqli))
#1 {main}
  thrown in /case.php on line 13
"#
        .as_bytes(),
        255,
    );
}
