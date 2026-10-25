<?php
// A generator suspended inside `yield from` reports the YIELD_FROM line, which
// Zend emits with the line the operand's compilation ends on
function outer() {
    yield 0;
    yield from (function () {
        yield 1;
        yield 2;
    })();
}
$o = outer();
$o->next();
$o->next();
var_dump((new ReflectionGenerator($o))->getExecutingLine());

function inner() {
    yield 1;
    yield 2;
}
function outer2() {
    yield 0;
    yield from inner();
}
$p = outer2();
$p->next();
$p->next();
var_dump((new ReflectionGenerator($p))->getExecutingLine());
var_dump((new ReflectionGenerator($p))->getExecutingGenerator() === $p);
var_dump(count((new ReflectionGenerator($p))->getTrace()));
