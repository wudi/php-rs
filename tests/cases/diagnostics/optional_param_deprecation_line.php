<?php
// zend_compile_params sets CG(zend_lineno) to each parameter's own line, so
// the "Optional parameter ... before required parameter" deprecation reports
// the optional parameter's line, not the function declaration's.
function a(
    string|null $a = null,
    $b,
) {}
function b(
    Foo&Bar $c = null,
    $d,
) {}
function c(
    (Foo&Bar)|null $e = null,
    $f,
) {}
