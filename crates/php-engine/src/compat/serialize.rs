#[test]
fn basics() {
    super::assert_php(
        r#"<?php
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
"#,
        b"d:1;d:0.1;d:-0;d:1.0E+100;d:NAN;d:INF;d:-INF;\na:5:{i:0;i:1;i:1;a:2:{i:0;i:2;i:1;i:3;}s:1:\"k\";N;i:2;b:1;i:3;b:0;}\na:3:{i:0;i:1;i:1;i:2;i:2;R:2;}\n\nDeprecated: Creation of dynamic property P::$dyn is deprecated in /case.php on line 9\nO:1:\"P\":5:{s:1:\"a\";i:1;s:4:\"~*~b\";i:2;s:4:\"~P~c\";i:3;s:1:\"d\";N;s:3:\"dyn\";s:1:\"x\";}\n\nDeprecated: Creation of dynamic property P::$dyn is deprecated in /case.php on line 11\nobject(P)#2 (5) {\n  [\"a\"]=>\n  int(1)\n  [\"b\":protected]=>\n  int(2)\n  [\"c\":\"P\":private]=>\n  int(3)\n  [\"d\"]=>\n  NULL\n  [\"dyn\"]=>\n  string(1) \"x\"\n}\nO:8:\"stdClass\":2:{s:4:\"self\";r:1;s:3:\"arr\";a:2:{i:0;r:1;i:1;r:1;}}\nobject(stdClass)#3 (2) {\n  [\"self\"]=>\n  *RECURSION*\n  [\"arr\"]=>\n  array(2) {\n    [0]=>\n    *RECURSION*\n    [1]=>\n    *RECURSION*\n  }\n}\narray(3) {\n  [0]=>\n  &int(9)\n  [1]=>\n  &int(9)\n  [2]=>\n  int(5)\n}\narray(2) {\n  [0]=>\n  &int(1)\n  [1]=>\n  &int(1)\n}\n\nWarning: unserialize(): Error at offset 0 of 3 bytes in /case.php on line 23\nbool(false)\n\nWarning: unserialize(): Error at offset 8 of 9 bytes in /case.php on line 24\nbool(false)\n\nWarning: unserialize(): Error at offset 13 of 13 bytes in /case.php on line 25\nbool(false)\n\nWarning: unserialize(): Extra data starting at offset 4 of 6 bytes in /case.php on line 26\nint(1)\nbool(false)\n\nWarning: unserialize(): Error at offset 0 of 4 bytes in /case.php on line 28\nbool(false)\nfloat(1500)\nfloat(0.5)\nfloat(NAN)\nint(0)\n\nWarning: unserialize(): Numerical result out of range in /case.php on line 30\nint(9223372036854775807)\nobject(__PHP_Incomplete_Class)#4 (2) {\n  [\"__PHP_Incomplete_Class_Name\"]=>\n  string(3) \"Foo\"\n  [\"a\"]=>\n  int(1)\n}\nstring(26) \"O:3:\"Foo\":1:{s:1:\"a\";i:1;}\"\n\nWarning: serialize(): \"nope\" returned as member variable from __sleep() but does not exist in /case.php on line 34\n\nWarning: serialize(): \"x\" is returned from __sleep() multiple times in /case.php on line 34\nO:1:\"S\":1:{s:1:\"x\";i:1;}\nwakeup\nobject(S)#4 (2) {\n  [\"x\"]=>\n  int(7)\n  [\"y\"]=>\n  int(2)\n}\nO:1:\"M\":2:{s:1:\"v\";i:3;s:5:\"extra\";i:1;}\nunser array(2) {\n  [\"v\"]=>\n  int(3)\n  [\"extra\"]=>\n  int(1)\n}\nobject(M)#4 (1) {\n  [\"v\"]=>\n  int(3)\n}\na:2:{i:0;E:3:\"E:A\";i:1;E:4:\"BE:X\";}\narray(3) {\n  [0]=>\n  enum(E::A)\n  [1]=>\n  enum(BE::X)\n  [2]=>\n  enum(E::A)\n}\n\nWarning: unserialize(): Undefined constant E::C in /case.php on line 43\n\nWarning: unserialize(): Error at offset 10 of 10 bytes in /case.php on line 43\nbool(false)\n\nWarning: unserialize(): Class 'P' is not an enum in /case.php on line 44\n\nWarning: unserialize(): Error at offset 0 of 10 bytes in /case.php on line 44\nbool(false)\nException: Serialization of 'Closure' is not allowed\nException: Serialization of 'class@anonymous' is not allowed\nException: Unserialization of 'Closure' is not allowed\nobject(__PHP_Incomplete_Class)#9 (1) {\n  [\"__PHP_Incomplete_Class_Name\"]=>\n  string(1) \"P\"\n}\nobject(P)#9 (4) {\n  [\"a\"]=>\n  int(1)\n  [\"b\":protected]=>\n  int(2)\n  [\"c\":\"P\":private]=>\n  int(3)\n  [\"d\"]=>\n  NULL\n}\nunserialize(): Option \"allowed_classes\" must be of type array|bool, int given\nunserialize(): Option \"max_depth\" must be greater than or equal to 0\narray(1) {\n  [0]=>\n  array(1) {\n    [0]=>\n    array(0) {\n    }\n  }\n}\n1.5\narray (\n  0 => \n  \\E::A,\n  1 => \n  \\P::__set_state(array(\n     'a' => 1,\n     'b' => 2,\n     'c' => 3,\n     'd' => NULL,\n  )),\n  2 => \n  (object) array(\n     'a' => 1,\n  ),\n)\n",
        0,
    );
}

#[test]
fn edge_cases() {
    super::assert_php(
        r#"<?php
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
"#,
        b"\nDeprecated: Box implements the Serializable interface, which is deprecated. Implement __serialize() and __unserialize() instead (or in addition, if support for old PHP versions is necessary) in /case.php on line 3\na:3:{i:0;O:8:\"stdClass\":0:{}i:1;C:3:\"Box\":22:{a:2:{i:0;r:2;i:1;r:2;}}i:2;r:2;}\nbool(true)\nbool(true)\nwakeup 3\nwakeup 2\nwakeup 1\nunser 1\nunser 1\nobject(U)#7 (1) {\n  [\"d\"]=>\n  object(U)#8 (1) {\n    [\"d\"]=>\n    int(5)\n  }\n}\n\nWarning: unserialize(): Extra data starting at offset 24 of 25 bytes in /case.php on line 25\nunser 1\nobject(U)#7 (1) {\n  [\"d\"]=>\n  int(1)\n}\n\nWarning: Insufficient data for unserializing - 5 required, 5 present in /case.php on line 26\n\nWarning: unserialize(): Error at offset 13 of 18 bytes in /case.php on line 26\nbool(false)\n\nWarning: Class W has no unserializer in /case.php on line 27\nobject(W)#7 (2) {\n  [\"n\"]=>\n  NULL\n  [\"c\"]=>\n  NULL\n}\n\nWarning: Erroneous data format for unserializing 'Box' in /case.php on line 28\n\nWarning: unserialize(): Error at offset 13 of 14 bytes in /case.php on line 28\nbool(false)\n\nWarning: Insufficient data for unserializing - 50 required, 5 present in /case.php on line 29\n\nWarning: unserialize(): Error at offset 14 of 19 bytes in /case.php on line 29\nbool(false)\n\nDeprecated: unserialize(): Unserializing the 'S' format is deprecated in /case.php on line 30\nstring(3) \"abc\"\n\nWarning: unserialize(): Error at offset 21 of 22 bytes in /case.php on line 31\nbool(false)\n\nWarning: unserialize(): Extra data starting at offset 29 of 33 bytes in /case.php on line 32\narray(1) {\n  [0]=>\n  object(stdClass)#7 (0) {\n  }\n}\narray(2) {\n  [0]=>\n  object(stdClass)#7 (0) {\n  }\n  [1]=>\n  object(stdClass)#7 (0) {\n  }\n}\narray(2) {\n  [0]=>\n  &object(stdClass)#7 (0) {\n  }\n  [1]=>\n  &object(stdClass)#7 (0) {\n  }\n}\narray(1) {\n  [0]=>\n  *RECURSION*\n}\nobject(stdClass)#7 (1) {\n  [\"a\"]=>\n  *RECURSION*\n}\narray(1) {\n  [\"a\"]=>\n  int(2)\n}\n\nWarning: unserialize(): Error at offset 11 of 16 bytes in /case.php on line 38\nbool(false)\n\nWarning: unserialize(): Error at offset 9 of 14 bytes in /case.php on line 39\nbool(false)\n\nWarning: unserialize(): Error at offset 7 of 12 bytes in /case.php on line 40\nbool(false)\n\nWarning: unserialize(): Error at offset 0 of 7 bytes in /case.php on line 41\nbool(false)\n\nWarning: unserialize(): Error at offset 0 of 13 bytes in /case.php on line 42\nbool(false)\nobject(__PHP_Incomplete_Class)#8 (1) {\n  [\"__PHP_Incomplete_Class_Name\"]=>\n  string(1) \"1\"\n}\n\nWarning: unserialize(): Error at offset 0 of 13 bytes in /case.php on line 44\nbool(false)\nobject(stdClass)#8 (1) {\n  [\"0\"]=>\n  int(5)\n}\nobject(stdClass)#8 (1) {\n  [\"0\"]=>\n  int(5)\n}\n\nWarning: unserialize(): Unexpected end of serialized data in /case.php on line 47\n\nWarning: unserialize(): Error at offset 0 of 1 bytes in /case.php on line 47\nbool(false)\n\nWarning: unserialize(): Unexpected end of serialized data in /case.php on line 48\n\nWarning: unserialize(): Error at offset 13 of 14 bytes in /case.php on line 48\nbool(false)\n\nWarning: unserialize(): Error at offset 13 of 22 bytes in /case.php on line 49\nbool(false)\n\nWarning: unserialize(): Error at offset 10 of 10 bytes in /case.php on line 50\nbool(false)\n\nWarning: unserialize(): Error at offset 6 of 10 bytes in /case.php on line 51\nbool(false)\n\nWarning: unserialize(): Invalid enum name 'E' (missing colon) in /case.php on line 52\n\nWarning: unserialize(): Error at offset 0 of 8 bytes in /case.php on line 52\nbool(false)\n\nWarning: unserialize(): Invalid enum name 'Nope' (missing colon) in /case.php on line 53\n\nWarning: unserialize(): Error at offset 0 of 11 bytes in /case.php on line 53\nbool(false)\n\nWarning: unserialize(): Class 'Nope' not found in /case.php on line 54\n\nWarning: unserialize(): Error at offset 0 of 13 bytes in /case.php on line 54\nbool(false)\nobject(T)#8 (4) {\n  [\"i\"]=>\n  int(3)\n  [\"s\"]=>\n  string(1) \"x\"\n  [\"r\"]=>\n  array(0) {\n  }\n  [\"f\"]=>\n  float(2)\n}\nCannot assign string to property T::$i of type int\nCannot modify readonly property T::$r\nO:1:\"T\":1:{s:1:\"s\";N;}\nobject(V)#9 (3) {\n  [\"a\":\"V\":private]=>\n  int(10)\n  [\"b\":protected]=>\n  int(20)\n  [\"c\"]=>\n  int(30)\n}\n\nDeprecated: Creation of dynamic property V::$c is deprecated in /case.php on line 65\nobject(V)#9 (4) {\n  [\"a\":\"V\":private]=>\n  int(1)\n  [\"b\":protected]=>\n  int(2)\n  [\"c\"]=>\n  int(3)\n  [\"c\":\"X\":private]=>\n  int(30)\n}\n\nDeprecated: Creation of dynamic property D::$z is deprecated in /case.php on line 68\nobject(D)#9 (1) {\n  [\"z\"]=>\n  int(1)\n}\nCannot create dynamic property RO::$y\n\nWarning: serialize(): SP::__sleep() should return an array only containing the names of instance-variables to serialize in /case.php on line 73\n\nWarning: serialize(): \"5\" returned as member variable from __sleep() but does not exist in /case.php on line 73\nO:2:\"SP\":3:{s:5:\"~SP~p\";i:1;s:4:\"~*~q\";i:2;s:1:\"r\";i:3;}\n\nWarning: serialize(): \"p\" returned as member variable from __sleep() but does not exist in /case.php on line 75\n\nWarning: serialize(): SC::__sleep() should return an array only containing the names of instance-variables to serialize in /case.php on line 75\n\nWarning: serialize(): \"5\" returned as member variable from __sleep() but does not exist in /case.php on line 75\nO:2:\"SC\":2:{s:4:\"~*~q\";i:2;s:1:\"r\";i:3;}\n\nWarning: serialize(): SN::__sleep() should return an array only containing the names of instance-variables to serialize in /case.php on line 77\nstring(2) \"N;\"\nSE::__serialize() must return an array\n\nDeprecated: BadSer implements the Serializable interface, which is deprecated. Implement __serialize() and __unserialize() instead (or in addition, if support for old PHP versions is necessary) in /case.php on line 80\nBadSer::serialize() must return a string or NULL\n\nDeprecated: NullSer implements the Serializable interface, which is deprecated. Implement __serialize() and __unserialize() instead (or in addition, if support for old PHP versions is necessary) in /case.php on line 82\nstring(18) \"a:2:{i:0;N;i:1;N;}\"\nd:0.3;d:0.33333;\nd:0.10000000000000001;\n\nWarning: unserialize(): Maximum depth of 2 exceeded. The depth limit can be changed using the max_depth unserialize() option or the unserialize_max_depth ini setting in /case.php on line 90\n\nWarning: unserialize(): Error at offset 23 of 34 bytes in /case.php on line 90\nbool(false)\nobject(__PHP_Incomplete_Class)#10 (0) {\n}\nO:3:\"Zed\":2:{s:1:\"a\";i:1;s:1:\"b\";O:3:\"Zed\":0:{}}\nobject(__PHP_Incomplete_Class)#10 (3) {\n  [\"__PHP_Incomplete_Class_Name\"]=>\n  string(3) \"Zed\"\n  [\"a\"]=>\n  int(1)\n  [\"b\"]=>\n  object(__PHP_Incomplete_Class)#13 (1) {\n    [\"__PHP_Incomplete_Class_Name\"]=>\n    string(3) \"Zed\"\n  }\n}\nobject(__PHP_Incomplete_Class)#14 (1) {\n  [\"__PHP_Incomplete_Class_Name\"]=>\n  string(3) \"Zed\"\n}\nobject(D)#15 (0) {\n}\nunserialize(): Option \"allowed_classes\" must be an array of class names, \"1x y\" given\nunserialize(): Option \"allowed_classes\" must be an array of class names, array given\nunserialize(): Option \"max_depth\" must be of type int, string given\n\\V::__set_state(array(\n   'a' => 1,\n   'b' => 2,\n   'c' => 3,\n))\narray (\n  0 => 1.0,\n  1 => 0.1,\n  2 => -0.0,\n  3 => 1.0E+50,\n  4 => \n  array (\n    0 => \n    \\D::__set_state(array(\n    )),\n  ),\n)\ndone\n",
        0,
    );
}

#[test]
fn incomplete_and_export() {
    super::assert_php(
        r#"<?php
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
"#,
        b"object(__PHP_Incomplete_Class)#1 (3) {\n  [\"__PHP_Incomplete_Class_Name\"]=>\n  string(7) \"Missing\"\n  [\"p\"]=>\n  int(1)\n  [\"q\":protected]=>\n  array(1) {\n    [0]=>\n    object(__PHP_Incomplete_Class)#2 (1) {\n      [\"__PHP_Incomplete_Class_Name\"]=>\n      string(7) \"Missing\"\n    }\n  }\n}\nstring(22) \"__PHP_Incomplete_Class\"\nbool(true)\n\nWarning: main(): The script tried to access a property on an incomplete object. Please ensure that the class definition \"Missing\" of the object you are trying to operate on was loaded _before_ unserialize() gets called or provide an autoloader to load the class definition in /case.php on line 7\nNULL\n\nWarning: main(): The script tried to access a property on an incomplete object. Please ensure that the class definition \"Missing\" of the object you are trying to operate on was loaded _before_ unserialize() gets called or provide an autoloader to load the class definition in /case.php on line 8\nbool(false)\nThe script tried to modify a property on an incomplete object. Please ensure that the class definition \"Missing\" of the object you are trying to operate on was loaded _before_ unserialize() gets called or provide an autoloader to load the class definition\nThe script tried to modify a property on an incomplete object. Please ensure that the class definition \"Missing\" of the object you are trying to operate on was loaded _before_ unserialize() gets called or provide an autoloader to load the class definition\nThe script tried to modify a property on an incomplete object. Please ensure that the class definition \"Missing\" of the object you are trying to operate on was loaded _before_ unserialize() gets called or provide an autoloader to load the class definition\nThe script tried to call a method on an incomplete object. Please ensure that the class definition \"Missing\" of the object you are trying to operate on was loaded _before_ unserialize() gets called or provide an autoloader to load the class definition\n\nWarning: inner(): The script tried to access a property on an incomplete object. Please ensure that the class definition \"Missing\" of the object you are trying to operate on was loaded _before_ unserialize() gets called or provide an autoloader to load the class definition in /case.php on line 13\nNULL\nbool(true)\nO:22:\"__PHP_Incomplete_Class\":0:{}\nThe script tried to modify a property on an incomplete object. Please ensure that the class definition \"unknown\" of the object you are trying to operate on was loaded _before_ unserialize() gets called or provide an autoloader to load the class definition\nloader(Made)\nobject(Made)#4 (1) {\n  [\"v\"]=>\n  int(5)\n}\nloader(Other)\n\nWarning: unserialize(): Function loader() hasn't defined the class it was called for in /case.php on line 23\nobject(__PHP_Incomplete_Class)#4 (1) {\n  [\"__PHP_Incomplete_Class_Name\"]=>\n  string(5) \"Other\"\n}\nInvalid callback no_such_function, function \"no_such_function\" not found or invalid function name\n\\Pt::__set_state(array(\n   'x' => 1,\n   'y' => \n  array (\n    0 => 1,\n    1 => 2,\n  ),\n   'z' => 'z\\'q',\n))\narray (\n  0 => \n  \\Color::Red,\n  'k' => \n  \\Size::L,\n  'o' => \n  (object) array(\n     'a' => \n    array (\n      0 => true,\n      1 => NULL,\n      2 => 1.5,\n    ),\n  ),\n  'n' => \n  (object) array(\n  ),\n)\n0.30000000000000004\n-0.0\n1.0E+100\n-9223372036854775807-1\n'a' . \"\\0\" . 'b\\'c\\\\'\n\nWarning: var_export does not handle circular references in /case.php on line 39\n(object) array(\n   'self' => NULL,\n)\narray (\n  0 => 1,\n  1 => \n  array (\n    0 => 2,\n  ),\n)\n",
        0,
    );
}

#[test]
fn interning() {
    super::assert_php(
        r#"<?php
// one-byte strings are interned (`string_finit_fast`), and a write to an
// interned string separates instead of mutating it in place
debug_zval_dump(unserialize('s:1:"a";'));
debug_zval_dump(unserialize('s:2:"ab";'));
debug_zval_dump(unserialize('s:0:"";'));
$a = 'a';
$a .= 'b';
debug_zval_dump($a);
"#,
        b"string(1) \"a\" interned\nstring(2) \"ab\" refcount(1)\nstring(0) \"\" interned\nstring(2) \"ab\" refcount(2)\n",
        0,
    );
}

#[test]
fn nested_contexts() {
    super::assert_php(
        r#"<?php
// serialize()/unserialize() called from magic methods: __serialize/__sleep/
// __wakeup/__unserialize get a fresh context, Serializable shares it.
class Inner { public $v = 1; }
class UsesMagic {
    public $o;
    function __construct() { $this->o = new Inner; }
    function __serialize(): array { return ['blob' => serialize([$this->o, $this->o]), 'o' => $this->o]; }
    function __unserialize(array $d): void { $this->o = $d['o']; var_dump(unserialize($d['blob'])); }
}
$m = new UsesMagic;
$s = serialize([$m, $m->o]);
echo $s, "\n";
var_dump(unserialize($s));

class Shared implements Serializable {
    public $data;
    function __construct($d = null) { $this->data = $d; }
    function serialize() { return serialize($this->data); }
    function unserialize($s) { $this->data = unserialize($s); }
}
$x = new Inner;
$val = 5;
$s = serialize([$x, new Shared([$x, 'y' => new Shared($x)]), $x]);
echo $s, "\n";
$u = unserialize($s);
var_dump($u);
var_dump($u[0] === $u[2], $u[1]->data[0] === $u[0], $u[1]->data['y']->data === $u[0]);

class Sleeper {
    public $a = 1, $b;
    function __sleep() { $this->b = serialize(new Inner); return ['a', 'b']; }
    function __wakeup() { $this->b = unserialize($this->b); }
}
$s = serialize([new Sleeper, new Sleeper]);
echo $s, "\n";
var_dump(unserialize($s));
"#,
        r#"a:2:{i:0;O:9:"UsesMagic":2:{s:4:"blob";s:46:"a:2:{i:0;O:5:"Inner":1:{s:1:"v";i:1;}i:1;r:2;}";s:1:"o";O:5:"Inner":1:{s:1:"v";i:1;}}i:1;r:4;}
array(2) {
  [0]=>
  object(Inner)#5 (1) {
    ["v"]=>
    int(1)
  }
  [1]=>
  object(Inner)#5 (1) {
    ["v"]=>
    int(1)
  }
}
array(2) {
  [0]=>
  object(UsesMagic)#3 (1) {
    ["o"]=>
    object(Inner)#4 (1) {
      ["v"]=>
      int(1)
    }
  }
  [1]=>
  object(Inner)#4 (1) {
    ["v"]=>
    int(1)
  }
}

Deprecated: Shared implements the Serializable interface, which is deprecated. Implement __serialize() and __unserialize() instead (or in addition, if support for old PHP versions is necessary) in /case.php on line 16
a:3:{i:0;O:5:"Inner":1:{s:1:"v";i:1;}i:1;C:6:"Shared":43:{a:2:{i:0;r:2;s:1:"y";C:6:"Shared":4:{r:2;}}}i:2;r:2;}
array(3) {
  [0]=>
  object(Inner)#3 (1) {
    ["v"]=>
    int(1)
  }
  [1]=>
  object(Shared)#5 (1) {
    ["data"]=>
    array(2) {
      [0]=>
      object(Inner)#3 (1) {
        ["v"]=>
        int(1)
      }
      ["y"]=>
      object(Shared)#6 (1) {
        ["data"]=>
        object(Inner)#3 (1) {
          ["v"]=>
          int(1)
        }
      }
    }
  }
  [2]=>
  object(Inner)#3 (1) {
    ["v"]=>
    int(1)
  }
}
bool(true)
bool(true)
bool(true)
a:2:{i:0;O:7:"Sleeper":2:{s:1:"a";i:1;s:1:"b";s:28:"O:5:"Inner":1:{s:1:"v";i:1;}";}i:1;O:7:"Sleeper":2:{s:1:"a";i:1;s:1:"b";s:28:"O:5:"Inner":1:{s:1:"v";i:1;}";}}
array(2) {
  [0]=>
  object(Sleeper)#8 (2) {
    ["a"]=>
    int(1)
    ["b"]=>
    object(Inner)#9 (1) {
      ["v"]=>
      int(1)
    }
  }
  [1]=>
  object(Sleeper)#7 (2) {
    ["a"]=>
    int(1)
    ["b"]=>
    object(Inner)#10 (1) {
      ["v"]=>
      int(1)
    }
  }
}
"#.as_bytes(),
        0,
    );
}

#[test]
fn references_magic() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"O:8:"stdClass":4:{s:1:"a";i:1;s:1:"b";R:2;s:1:"c";r:1;s:1:"d";a:2:{i:0;R:2;i:1;r:1;}}
object(stdClass)#2 (4) {
  ["a"]=>
  &int(1)
  ["b"]=>
  &int(1)
  ["c"]=>
  *RECURSION*
  ["d"]=>
  array(2) {
    [0]=>
    &int(1)
    [1]=>
    *RECURSION*
  }
}
int(42)
int(42)
a:3:{i:0;i:1;i:1;i:2;i:2;a:3:{i:0;i:1;i:1;i:2;i:2;R:4;}}
a:3:{i:0;O:8:"stdClass":0:{}i:1;R:2;i:2;r:2;}
array(3) {
  [0]=>
  &object(stdClass)#4 (0) {
  }
  [1]=>
  &object(stdClass)#4 (0) {
  }
  [2]=>
  object(stdClass)#4 (0) {
  }
}
a:3:{s:1:"a";i:1;s:1:"b";R:2;s:1:"c";a:1:{i:0;R:2;}}
array(3) {
  ["a"]=>
  &int(1)
  ["b"]=>
  &int(1)
  ["c"]=>
  array(1) {
    [0]=>
    &int(1)
  }
}

Deprecated: Creation of dynamic property Q2::$z is deprecated in /case.php on line 24
object(Q2)#4 (2) {
  ["a"]=>
  NULL
  ["z"]=>
  int(1)
}
O:7:"HasEnum":2:{s:1:"s";E:6:"Suit:H";s:4:"list";a:1:{i:0;E:6:"Suit:S";}}
object(HasEnum)#6 (2) {
  ["s"]=>
  enum(Suit::H)
  ["list"]=>
  array(1) {
    [0]=>
    enum(Suit::S)
  }
}

Warning: unserialize(): Suit::X is not an enum case in /case.php on line 29

Warning: unserialize(): Error at offset 13 of 13 bytes in /case.php on line 29
bool(false)

Warning: unserialize(): Undefined constant Suit::Z in /case.php on line 30

Warning: unserialize(): Error at offset 13 of 13 bytes in /case.php on line 30
bool(false)

Fatal error: Uncaught Error: Cannot instantiate enum Suit in /case.php:31
Stack trace:
#0 /case.php(31): unserialize('O:4:"Suit":0:{}')
#1 {main}
  thrown in /case.php on line 31
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn roundtrip() {
    super::assert_php(
        r#"<?php
echo serialize(1), "|", serialize(1.5), "|", serialize("hi"), "|", serialize(true), "|", serialize(null), "\n";
echo serialize([1, "two", 3.5]), "\n";
echo serialize(["a" => 1, "b" => [2, 3]]), "\n";
var_dump(unserialize('i:42;'), unserialize('s:2:"hi";'), unserialize('a:2:{i:0;i:1;s:1:"a";i:2;}'));
echo unserialize(serialize(["x" => [1, 2]]))["x"][1], "\n";
"#,
        r#"i:1;|d:1.5;|s:2:"hi";|b:1;|N;
a:3:{i:0;i:1;i:1;s:3:"two";i:2;d:3.5;}
a:2:{s:1:"a";i:1;s:1:"b";a:2:{i:0;i:2;i:1;i:3;}}
int(42)
string(2) "hi"
array(2) {
  [0]=>
  int(1)
  ["a"]=>
  int(2)
}
2
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn unserialize_hash() {
    super::assert_php(
        r#"<?php
// unserialize() initializes arrays as mixed tables (var_unserializer.re calls
// hash_real_init_mixed), so debug_zval_dump never prints "packed"
debug_zval_dump(unserialize('a:1:{i:0;O:8:"stdClass":0:{}}'));
debug_zval_dump(unserialize('a:2:{i:0;i:1;i:1;i:2;}'));
debug_zval_dump([1, 2]);
"#,
        r#"array(1) refcount(1){
  [0]=>
  object(stdClass)#1 (0) refcount(1){
  }
}
array(2) refcount(1){
  [0]=>
  int(1)
  [1]=>
  int(2)
}
array(2) packed refcount(2){
  [0]=>
  int(1)
  [1]=>
  int(2)
}
"#
        .as_bytes(),
        0,
    );
}
