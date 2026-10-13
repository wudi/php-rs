<?php
// nested Serializable with shared numbering
class Box implements Serializable {
    public $items = [];
    function serialize() { return serialize($this->items); }
    function unserialize($s) { $this->items = unserialize($s); }
}
$o = new stdClass;
$b = new Box;
$b->items = [$o, $o];
$s = serialize([$o, $b, $o]);
echo $s, "\n";
$u = unserialize($s);
var_dump($u[0] === $u[2], $u[1]->items[0] === $u[0]);

// wakeup order
class W { public $n; public $c; function __construct($n, $c = null) { $this->n = $n; $this->c = $c; } function __wakeup() { echo "wakeup {$this->n}\n"; } }
unserialize(serialize(new W(1, new W(2, new W(3)))));
// __unserialize order + delayed
class U { public $d; function __serialize(): array { return ['d' => $this->d]; } function __unserialize(array $a): void { echo "unser ", json_encode_ish($a), "\n"; $this->d = $a['d']; } }
function json_encode_ish($a) { return is_array($a) ? count($a) : gettype($a); }
$x = new U; $x->d = new U; $x->d->d = 5;
var_dump(unserialize(serialize($x)));
// errors
var_dump(unserialize('O:1:"U":1:{s:1:"d";i:1;}x'));
var_dump(unserialize('C:3:"Box":5:{i:1;}'));
var_dump(unserialize('C:1:"W":2:{ab}'));
var_dump(unserialize('O:3:"Box":0:{}'));
var_dump(unserialize('C:3:"Box":50:{i:1;}'));
var_dump(unserialize('S:3:"\61bc";'));
var_dump(unserialize('a:2:{i:0;i:1;i:1;r:1;}'));
var_dump(unserialize('a:1:{i:0;O:8:"stdClass":0:{}}r:2;'));
var_dump(unserialize('a:2:{i:0;O:8:"stdClass":0:{}i:1;r:2;}'));
var_dump(unserialize('a:2:{i:0;O:8:"stdClass":0:{}i:1;R:2;}'));
var_dump(unserialize('a:1:{i:0;R:1;}'));
var_dump(unserialize('O:8:"stdClass":1:{s:1:"a";R:1;}'));
var_dump(unserialize('a:2:{s:1:"a";i:1;s:1:"a";i:2;}'));
var_dump(unserialize('a:1:{d:1.5;i:1;}'));
var_dump(unserialize('a:1:{b:1;i:1;}'));
var_dump(unserialize('a:1:{N;i:1;}'));
var_dump(unserialize('a:-1:{}'));
var_dump(unserialize('O:-1:"x":0:{}'));
var_dump(unserialize('O:1:"1":0:{}'));
var_dump(unserialize('O:2:"a-":0:{}'));
var_dump(unserialize('O:8:"stdClass":1:{i:0;i:5;}'));
var_dump(unserialize('O:8:"stdClass":1:{s:1:"0";i:5;}'));
var_dump(unserialize('}'));
var_dump(unserialize('a:2:{i:0;i:1;}'));
var_dump(unserialize('a:1:{i:0;i:1;i:1;i:2;}'));
var_dump(unserialize('s:5:"abc";'));
var_dump(unserialize('s:1:"abc";'));
var_dump(unserialize('E:1:"E";'));
var_dump(unserialize('E:4:"Nope";'));
var_dump(unserialize('E:6:"Nope:A";'));
// typed / readonly
class T { public int $i; public ?string $s = null; public readonly array $r; public float $f; }
var_dump(unserialize('O:1:"T":4:{s:1:"i";i:3;s:1:"s";s:1:"x";s:1:"r";a:0:{}s:1:"f";i:2;}'));
try { var_dump(unserialize('O:1:"T":1:{s:1:"i";s:1:"x";}')); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
$t = unserialize('O:1:"T":1:{s:1:"r";a:1:{i:0;i:1;}}');
try { $t->r = []; } catch (Error $e) { echo $e->getMessage(), "\n"; }
echo serialize(unserialize('O:1:"T":0:{}')), "\n";
// visibility change
class V { private $a = 1; protected $b = 2; public $c = 3; }
var_dump(unserialize('O:1:"V":3:{s:1:"a";i:10;s:1:"b";i:20;s:4:"' . "\0*\0" . 'c";i:30;}'));
var_dump(unserialize('O:1:"V":1:{s:4:"' . "\0" . 'X' . "\0" . 'c";i:30;}'));
// dynamic
class D {}
var_dump(unserialize('O:1:"D":1:{s:1:"z";i:1;}'));
readonly class RO { public int $x; }
try { var_dump(unserialize('O:2:"RO":1:{s:1:"y";i:1;}')); } catch (Error $e) { echo $e->getMessage(), "\n"; }
// sleep
class SP { private $p = 1; protected $q = 2; public $r = 3; public int $t; function __sleep() { return ['p', 'q', 'r', 't', 5]; } }
echo str_replace("\0", '~', serialize(new SP)), "\n";
class SC extends SP { }
echo str_replace("\0", '~', serialize(new SC)), "\n";
class SN { function __sleep() { return 5; } }
var_dump(serialize(new SN));
class SE { function __serialize() { return 5; } }
try { serialize(new SE); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
class BadSer implements Serializable { function serialize() { return 5; } function unserialize($d) {} }
try { serialize(new BadSer); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
class NullSer implements Serializable { function serialize() { return null; } function unserialize($d) {} }
$n = new NullSer;
var_dump(serialize([$n, $n]));
ini_set('serialize_precision', 5);
echo serialize(0.1 + 0.2), serialize(1/3), "\n";
ini_set('serialize_precision', 17);
echo serialize(0.1), "\n";
ini_set('serialize_precision', -1);
var_dump(unserialize('a:1:{i:0;a:1:{i:0;a:1:{i:0;i:1;}}}', ['max_depth' => 2]));
var_dump(unserialize(serialize(new __PHP_Incomplete_Class)));
$ic = unserialize('O:3:"Zed":2:{s:1:"a";i:1;s:1:"b";O:3:"Zed":0:{}}');
echo serialize($ic), "\n";
var_dump($ic);
var_dump(unserialize('O:3:"Zed":0:{}', ['allowed_classes' => true]));
var_dump(unserialize('O:1:"D":0:{}', ['allowed_classes' => ['d', new class { function __toString() { return 'X'; } }]]));
try { unserialize('O:1:"D":0:{}', ['allowed_classes' => ['1x y']]); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { unserialize('O:1:"D":0:{}', ['allowed_classes' => [[]]]); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { unserialize('O:1:"D":0:{}', ['max_depth' => 'x']); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_export(new V); echo "\n";
var_export([1.0, 0.1, -0.0, 1e50, [new D]]); echo "\n";
echo "done\n";
