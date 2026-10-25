<?php
// CE_CONSTANTS_TABLE order: a user class lists its own constants first and
// inherits afterwards, while an internal class declares its constants after
// zend_do_inheritance, so inherited names keep the earlier slot.
class P { const PC = 1; private const PP = 9; }
interface I { const IC = 2; }
class C extends P implements I { const CC = 3; }
echo implode(',', array_keys((new ReflectionClass('C'))->getConstants())), "\n";

// an override re-takes the declaration's slot
class C2 extends P { const CC = 3; const PC = 4; }
echo implode(',', array_keys((new ReflectionClass('C2'))->getConstants())), "\n";

echo implode(',', array_keys((new ReflectionClass('ArrayIterator'))->getConstants())), "\n";
echo implode(',', array_keys((new ReflectionClass('RecursiveArrayIterator'))->getConstants())), "\n";
class R extends RecursiveArrayIterator { const X = 5; }
echo implode(',', array_keys((new ReflectionClass('R'))->getConstants())), "\n";

var_dump((new ReflectionClass('C2'))->getConstants());
var_dump((new ReflectionClass('C2'))->getConstant('PP'));
