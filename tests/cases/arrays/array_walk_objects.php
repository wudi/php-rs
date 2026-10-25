<?php
// array_walk() accepts array|object (Z_PARAM_ARRAY_OR_OBJECT_EX, array.c:1599)
class C
{
    public $pub = 1;
    protected $prot = 2;
    private $priv = 3;
}
$o = new C;
$o->dyn = 4;
array_walk($o, function (&$v, $k) { echo bin2hex($k), "=$v\n"; $v = 9; });
var_dump($o);

// stdClass keys stay strings even when numeric
$st = new stdClass;
$st->{'1'} = 'a';
array_walk($st, function (&$v, $k) { var_dump($k); });
array_walk_recursive($st, function (&$v, $k) { var_dump($k); });

try { array_walk("abc", 'trim'); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { array_walk_recursive(1, 'trim'); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }

// a temporary in the by-ref position is a Notice, not an Error
// (ZEND_SEND_VAR_NO_REF, zend_vm_def.h:4988)
array_walk(new C, 'trim');
echo "done\n";

// a callback that replaces the array continues on the new table
$a = [1, 2, 3];
array_walk($a, function ($v, $k) {
    echo "$k=>$v\n";
    if ($v == 2) {
        $GLOBALS['a'] = [4, 5];
    }
});
var_dump($a);

// removals shift the hash-iterator slot
$b = array_fill(0, 6, 1);
array_walk($b, function ($v, $k) use (&$b) {
    echo "$k\n";
    unset($b[$k], $b[$k + 1]);
});

// a self-referencing array recurses into an Error
$r = [1];
$r[] = &$r;
try {
    array_walk_recursive($r, function ($v, $k) { echo "$k\n"; });
} catch (Error $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
