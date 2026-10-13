<?php
// __PHP_Incomplete_Class: unknown classes, property/method access
$s = 'O:7:"Missing":2:{s:1:"p";i:1;s:4:"' . "\0*\0" . 'q";a:1:{i:0;O:7:"Missing":0:{}}}';
$o = unserialize($s);
var_dump($o);
var_dump(get_class($o), is_object($o));
var_dump($o->p);
var_dump(isset($o->p));
try { $o->p = 2; } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { $o->arr[] = 2; } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { unset($o->p); } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { $o->m(); } catch (Error $e) { echo $e->getMessage(), "\n"; }
function inner($o) { return $o->p; }
var_dump(inner($o));
var_dump(serialize($o) === $s);
$blank = new __PHP_Incomplete_Class;
echo serialize($blank), "\n";
try { $blank->x = 1; } catch (Error $e) { echo $e->getMessage(), "\n"; }
// unserialize_callback_func
ini_set('unserialize_callback_func', 'loader');
function loader($c) { echo "loader($c)\n"; if ($c === 'Made') { eval('class Made { public $v; }'); } }
var_dump(unserialize('O:4:"Made":1:{s:1:"v";i:5;}'));
var_dump(unserialize('O:5:"Other":0:{}'));
ini_set('unserialize_callback_func', 'no_such_function');
try { unserialize('O:6:"Other2":0:{}'); } catch (Error $e) { echo $e->getMessage(), "\n"; }
ini_restore('unserialize_callback_func');
// var_export of objects and nested values
class Pt { public $x = 1; protected $y = [1, 2]; private $z = 'z\'q'; }
enum Color { case Red; }
enum Size: int { case L = 3; }
var_export(new Pt); echo "\n";
var_export([Color::Red, 'k' => Size::L, 'o' => (object)['a' => [true, null, 1.5]], 'n' => new stdClass]); echo "\n";
var_export(0.1 + 0.2); echo "\n";
var_export(-0.0); echo "\n";
var_export(1e100); echo "\n";
var_export(PHP_INT_MIN); echo "\n";
var_export("a\0b'c\\"); echo "\n";
$r = new stdClass; $r->self = $r;
var_export($r); echo "\n";
echo var_export([1, [2]], true), "\n";
