<?php
// getInterfaceNames order: declared interfaces first, then their ancestors in
// reverse (`zend_do_implement_interfaces`); enum UnitEnum/BackedEnum go last
interface T {}
interface S1 extends T {}
interface S2 extends T {}
interface P1 extends S1 {}
interface P2 extends S2 {}
class A implements P1, P2 {}
class B implements S1, S2 {}
class C implements S1, P2 {}
interface Q extends S1, S2 {}
class D implements Q {}
enum E: int {
    case X = 1;
}
foreach (['A', 'B', 'C', 'D', 'Q', 'E'] as $c) {
    echo $c, ': ', implode(', ', (new ReflectionClass($c))->getInterfaceNames()), "\n";
}
echo (new ReflectionClass('A'));
