<?php
// ZEND_FETCH_CLASS's per-op cache must not remember a failed lookup: the
// class becomes visible later in the same request (eval, autoload).
function make() {
    return new C;
}
try {
    make();
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
eval('class C { public $x = 1; }');
var_dump(make()->x);
// the cached class must still be the same entry after a second call
$o = make();
var_dump($o instanceof C);
