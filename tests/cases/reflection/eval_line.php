<?php
// A heredoc's AST line is where its body starts, so `eval(<<<E ... E)` reports
// the body line, not the `eval(` line (`zend_ast_create_zval_with_lineno`).
eval(<<<'A'
class A {
}
A
);
eval(<<<'B'

class B {}
B
);
eval("class C {}
");
echo (new ReflectionClass('A'))->getFileName(), "\n";
echo (new ReflectionClass('B'))->getFileName(), "\n";
echo (new ReflectionClass('C'))->getFileName(), "\n";
