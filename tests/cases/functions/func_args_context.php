<?php
// func_num_args/func_get_args/func_get_arg look at `EX(prev_execute_data)`:
// the caller must be a function, not the main script or a closure's top level.
// func_get_arg validates its offset before that check (zend_builtin_functions.c:266).
function show(callable $f): void {
    try {
        var_dump($f());
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}

function one($a) {
    $a = 5;                                  // the argument is copied, not read back
    echo func_get_arg(0), "\n";
    var_dump(func_num_args(), func_get_args());
}
one(2);

// global scope: the main script is a code frame
show(fn() => func_num_args());
show(fn() => func_get_args());
show(fn() => func_get_arg(0));
show(fn() => func_get_arg(-1));              // the offset is checked first
show(fn() => func_get_arg(7));

// inside a function with no such argument
function two($a, $b) {
    show(fn() => func_get_arg(2));
}
two(1, 2);

// the argument list is the one the callee was called with, extras included
function variadic($a, ...$rest) {
    var_dump(func_num_args(), func_get_args());
}
variadic(1, 2, 3);

// a method sees its own arguments
class M {
    public function m($x) {
        var_dump(func_num_args(), func_get_arg(0));
    }
}
(new M)->m('m');

// after the main script returned, there is no caller frame at all
register_shutdown_function(function () {
    try {
        var_dump(func_num_args());
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
});
