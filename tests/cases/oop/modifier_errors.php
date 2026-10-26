<?php
// zend_add_member_modifier / zend_add_class_modifier throw CompileError from
// the grammar action, so the message is produced at parse time, is catchable
// in eval/include, and reports the line of the token *after* the modifier
// list (the member keyword or the name), not the modifier itself.
$cases = [
    'class A1 { final abstract function f() {} }',
    'class A2 { public public $x; }',
    'class A3 { public protected $x; }',
    'final abstract class A4 {}',
    'final final class A5 {}',
    'readonly readonly class A6 {}',
    'abstract abstract class A7 {}',
    'class A8 { readonly function f() {} }',
    'class A9 { static const X = 1; }',
    'class A10 { abstract const X = 1; }',
    'class A11 { public(set) public(set) int $x; }',
    'class A12 { function __construct(public static $x) {} }',
    'class A13 {
        public
        static
        $x;
    }',
    'class A14 {
        final
        abstract
        function f() {}
    }',
    'new abstract class {};',
    'new final class {};',
    'new readonly readonly class {};',
    'new abstract final class {};',
];
foreach ($cases as $code) {
    try {
        eval($code);
        echo "no error\n";
    } catch (CompileError $e) {
        printf("%s (line %d)\n", $e->getMessage(), $e->getLine());
    }
}
