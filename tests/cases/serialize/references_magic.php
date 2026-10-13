<?php
$o = new stdClass;
$o->a = 1;
$o->b = &$o->a;
$o->c = $o;
$o->d = [&$o->a, $o];
echo serialize($o), "\n";
$u = unserialize(serialize($o));
var_dump($u);
$u->a = 42;
var_dump($u->b, $u->d[0]);
$arr = [1, 2];
$arr[2] = &$arr;
echo serialize($arr), "\n";
$x = new stdClass;
$data = [$x, &$x, $x];
echo serialize($data), "\n";
var_dump(unserialize(serialize($data)));
$y = 1;
$data2 = ['a' => &$y, 'b' => &$y, 'c' => [&$y]];
echo serialize($data2), "\n";
var_dump(unserialize(serialize($data2)));
class Q2 { public $a; }
try { var_dump(unserialize('O:2:"Q2":1:{s:1:"z";i:1;}')); } catch (Throwable $e) { echo $e->getMessage(), "\n"; }
enum Suit: string { case H = 'h'; case S = 's'; const X = 1; }
class HasEnum { public Suit $s = Suit::H; public array $list = [Suit::S]; }
echo serialize(new HasEnum), "\n";
var_dump(unserialize(serialize(new HasEnum)));
var_dump(unserialize('E:6:"Suit:X";'));
var_dump(unserialize('E:6:"Suit:Z";'));
var_dump(unserialize('O:4:"Suit":0:{}'));
spl_autoload_register(function ($c) { echo "autoload $c\n"; if ($c === 'Late') { eval('class Late { public $v; function __wakeup() { echo "late wakeup\n"; } }'); } });
var_dump(unserialize('O:4:"Late":1:{s:1:"v";i:1;}'));
var_dump(unserialize('O:4:"Gone":0:{}'));
var_dump(unserialize('E:6:"Gone:A";'));
var_dump(unserialize('O:4:"Late":0:{}', ['allowed_classes' => ['other']]));
class Hooked { public int $v { get => $this->v * 2; set => $value + 1; } public $virt { get => 5; } }
$h = new Hooked; $h->v = 3;
echo serialize($h), "\n";
var_dump(unserialize(serialize($h)));
var_dump(unserialize('O:6:"Hooked":1:{s:4:"virt";i:1;}'));
abstract class Abs {}
interface Ifc {}
try { var_dump(unserialize('O:3:"Abs":0:{}')); } catch (Error $e) { echo $e->getMessage(), "\n"; }
try { var_dump(unserialize('O:3:"Ifc":0:{}')); } catch (Error $e) { echo $e->getMessage(), "\n"; }
$e = unserialize(serialize(new Exception("msg", 3)));
var_dump($e->getMessage(), $e->getCode());
echo serialize(1.5e-7), serialize(123456789012345678.0), serialize(PHP_INT_MAX), serialize(PHP_INT_MIN), "\n";
var_dump(unserialize(serialize(PHP_INT_MIN)), unserialize('i:9223372036854775808;'), unserialize('i:-9223372036854775808;'), unserialize('i:+5;'), unserialize('d:-1.e3;'));
var_dump(unserialize(false), unserialize('N;'), unserialize('b:0;'));
class Dtor { public $n; function __construct($n) { $this->n = $n; } function __destruct() { echo "dtor {$this->n}\n"; } function __wakeup() { echo "wakeup {$this->n}\n"; if ($this->n == 2) throw new Exception("boom"); } }
try {
    var_dump(unserialize(serialize([new Dtor(1), new Dtor(2), new Dtor(3)])));
} catch (Exception $e) { echo "caught ", $e->getMessage(), "\n"; }
echo "--\n";
var_dump(unserialize('a:2:{i:0;O:4:"Dtor":1:{s:1:"n";i:7;}i:1;O:4:"Dtor":1:{s:1:"n";i:8;}'));
echo "--\n";
set_error_handler(function ($no, $str) { throw new ErrorException($str); });
try { unserialize('i:'); } catch (ErrorException $e) { echo "EE ", $e->getMessage(), "\n"; }
try { unserialize('O:1:"Q":1:{s:1:"x";i:1;}'); var_dump(1); } catch (ErrorException $e) { echo "EE ", $e->getMessage(), "\n"; }
restore_error_handler();
echo "done
";
