<?php
// Keywords are case-insensitive; names and property names are not.
Interface ExtendsIterator extends Iterator {
}
Class IteratorImpl implements Iterator {
    PUBLIC function next(): void {}
    PUBLIC function key(): mixed {}
    PUBLIC function rewind(): void {}
    PUBLIC function current(): mixed {}
    PUBLIC function valid(): bool {}
}
Class ExtendsIteratorImpl extends IteratorImpl {
}
FOREACH ([1, 2] AS $k => $v) {
    ECHO $k, '=', $v, "\n";
}
SWITCH (1) {
    CASE 1:
        ECHO "one\n";
        BREAK;
    DEFAULT:
        ECHO "other\n";
}
TRY {
    THROW NEW Exception('x');
} CATCH (Exception $e) {
    ECHO $e->getMessage(), "\n";
} FINALLY {
    ECHO "finally\n";
}
$o = NEW stdClass;
$o->PUBLIC = 3;
ECHO $o->PUBLIC, "\n";
ECHO (INT) '4', (STRING) 5, (ARRAY) 'x' === ['x'] ? 'y' : 'n', "\n";
ECHO __CLASS__ === __class__ ? "magic\n" : "no\n";
VAR_DUMP(__LINE__ === __line__);
class C { CONST X = 1; PUBLIC STATIC $S = 2; }
ECHO C::X, C::$S, "\n";
VAR_DUMP((new ReflectionClass('ExtendsIterator'))->isInterface());
VAR_DUMP((new ReflectionClass('ExtendsIteratorImpl'))->isIterateable());
