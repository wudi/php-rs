<?php
// zend_ast.c:569: evaluating a constant expression reports the declaring
// class's file and the AST's own line, names the class as written, and adds
// a [constant expression] frame for the point the fetch happened at
// (bug77664).
class ErrorWrapper
{
    public $context;
    public $var = self::INVALID;
}
stream_wrapper_register('error', ErrorWrapper::class);
try {
    file_get_contents('error://test');
} catch (Error $e) {
    echo $e->getMessage(), ' @', $e->getLine(), "\n";
    print_r($e->getTrace());
}
class C
{
    const A = 1
        % 0;
}
try {
    var_dump(C::A);
} catch (Error $e) {
    echo $e->getMessage(), ' @', $e->getLine(), "\n";
    print_r($e->getTrace());
}
