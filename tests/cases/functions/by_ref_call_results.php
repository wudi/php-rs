<?php
// A value-returning call is an IS_VAR: reaching a by-ref parameter takes
// ZEND_SEND_VAR_NO_REF's Notice and the call proceeds on a wrapped temporary.
function give() {
    return [1, 2];
}
var_dump(array_pop(give()));
function giveStr() {
    return 'v';
}
function takesRef(&$x) {
    var_dump($x);
    $x = 'changed';
}
takesRef(giveStr());

// A by-ref return is a real reference and propagates.
function &getRef() {
    static $v = [10];
    return $v;
}
function setFirst(&$slot) {
    $slot = 99;
}
setFirst(getRef()[0]);
var_dump(getRef());

// A special-compiled call leaves a TMP: SEND_VAL_EX raises instead.
try {
    str_replace('a', 'b', 'c', strlen('d'));
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    str_replace('a', 'b', 'c', trim(' x '));
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

// String offsets cannot become references.
function want_ref(&$x) {
    $x = 'z';
}
$s = 'abc';
try {
    want_ref($s[0]);
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
try {
    $r = &$s[0];
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}

// A callback argument that throws while resolving does not chain a TypeError.
spl_autoload_register(function ($class) {
    throw new Exception("Failed");
});
try {
    array_map('A::b', []);
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
