<?php
echo serialize(1.0), serialize(0.1), serialize(-0.0), serialize(1e100), serialize(NAN), serialize(INF), serialize(-INF), "\n";
echo serialize([1, [2, 3], "k" => null, true, false]), "\n";
$a = [1, 2];
$a[] = &$a[0];
echo serialize($a), "\n";
class P { public $a = 1; protected $b = 2; private $c = 3; public $d; }
$p = new P;
$p->dyn = "x";
echo str_replace("\0", "~", serialize($p)), "\n";
var_dump(unserialize(serialize($p)));
$o = new stdClass;
$o->self = $o;
$o->arr = [$o, $o];
echo serialize($o), "\n";
var_dump(unserialize(serialize($o)));
$x = 5;
$arr = [&$x, &$x, $x];
$u = unserialize(serialize($arr));
$u[0] = 9;
var_dump($u);
var_dump(unserialize('a:2:{i:0;i:1;i:1;R:2;}'));
var_dump(unserialize('i:5'));
var_dump(unserialize('s:3:"ab";'));
var_dump(unserialize('a:1:{i:0;i:1;'));
var_dump(unserialize('i:1;xx'));
var_dump(unserialize(''));
var_dump(unserialize('b:2;'));
var_dump(unserialize('d:1.5e3;'), unserialize('d:.5;'), unserialize('d:NAN;'), unserialize('i:-0;'));
var_dump(unserialize('i:99999999999999999999;'));
var_dump(unserialize('O:3:"Foo":1:{s:1:"a";i:1;}'));
var_dump(serialize(unserialize('O:3:"Foo":1:{s:1:"a";i:1;}')));
class S { public $x = 1, $y = 2; function __sleep() { return ['x', 'nope', 'x']; } function __wakeup() { echo "wakeup\n"; } }
echo serialize(new S), "\n";
var_dump(unserialize('O:1:"S":1:{s:1:"x";i:7;}'));
class M { public $v = 3; function __serialize(): array { return ['v' => $this->v, 'extra' => 1]; } function __unserialize(array $d): void { echo "unser "; var_dump($d); $this->v = $d['v']; } }
echo serialize(new M), "\n";
var_dump(unserialize(serialize(new M)));
enum E { case A; case B; }
enum BE: string { case X = 'x'; }
echo serialize([E::A, BE::X]), "\n";
var_dump(unserialize(serialize([E::A, BE::X, E::A])));
var_dump(unserialize('E:3:"E:C";'));
var_dump(unserialize('E:3:"P:a";'));
try { serialize(function () {}); } catch (Exception $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { serialize(new class {}); } catch (Exception $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
try { unserialize('O:7:"Closure":0:{}'); } catch (Exception $e) { echo get_class($e), ": ", $e->getMessage(), "\n"; }
var_dump(unserialize('O:1:"P":0:{}', ['allowed_classes' => false]));
var_dump(unserialize('O:1:"P":0:{}', ['allowed_classes' => ['p']]));
try { unserialize('i:1;', ['allowed_classes' => 1]); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { unserialize('i:1;', ['max_depth' => -1]); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
var_dump(unserialize('a:1:{i:0;a:1:{i:0;a:0:{}}}', ['max_depth' => 2]));
var_export(1.5); echo "\n";
var_export([E::A, new P, (object)['a' => 1]]); echo "\n";
