<?php
// A closure takes the pending doc comment at its own backup_doc_comment slot,
// so a body comment does not shadow the enclosing one, and a comment inside
// an attribute group belongs to the closure there, not to the declaration.
/** outer */
$f = function () {
    /** body */
};
var_dump((new ReflectionFunction($f))->getDocComment());

/** arrow */
$g = fn() => 1;
var_dump((new ReflectionFunction($g))->getDocComment());

/** after */
function h() {}
var_dump((new ReflectionFunction('h'))->getDocComment());

/** class doc */
#[Attr(
    /** closure arg */
    static function () {},
)]
class C {}
var_dump((new ReflectionClass('C'))->getDocComment());
$a = (new ReflectionClass('C'))->getAttributes()[0]->getArguments();
var_dump((new ReflectionFunction($a[0]))->getDocComment());

/** promoted */
class P
{
    public function __construct(
        /** promoted doc */
        public int $x = 1,
    ) {
    }
}
var_dump((new ReflectionProperty('P', 'x'))->getDocComment());
echo new ReflectionClass('P');
