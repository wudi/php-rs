<?php
// ZEND_VM COMMUTATIVE: the operands of *.&,|,^,xor,==,=== are swapped at
// compile time when op1's kind sorts before op2's (UNUSED < CONST < TMP <
// VAR < CV), and the "Unsupported operand types" message follows the swap.
class Thing {}
function run($e) {
    try {
        eval("return $e;");
    } catch (Throwable $t) {
        echo $e, ' => ', $t->getMessage(), "\n";
    }
}
$x = new Thing();
$r = STDOUT;
run('[] * $x');
run('$x * []');
run('$r & $x');
run('$x & $r');
run('[] . new Thing()');
run('new Thing() . []');
