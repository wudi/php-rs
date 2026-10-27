<?php
// TICKS ops follow every ticked statement; the tick scope is fixed at compile
// time (a function body inherits it), and a function is unticked.
declare(ticks=2);

function tick() { echo "tick\n"; }
function f() { echo "a\n"; echo "b\n"; }

register_tick_function('tick');
echo "one\n";
f();
echo "two\n";
if (true) { echo "three\n"; }

class C { const X = 1; }
declare(ticks=1) {
    echo "block\n";
    echo "block2\n";
}
echo "after\n";

unregister_tick_function('tick');
echo "quiet\n";
var_dump(register_tick_function('tick'));
echo "back\n";
