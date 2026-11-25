<?php
// The builtin frame must expose live by-reference arguments while callbacks
// grow/move the VM's frame vector and inspect the suspended builtin's trace.
function inspect_walk_arguments(int $depth): void {
    if ($depth > 0) {
        inspect_walk_arguments($depth - 1);
        return;
    }
    foreach (debug_backtrace() as $frame) {
        if ($frame['function'] === 'array_walk') {
            var_dump($frame['args'][0]);
            return;
        }
    }
}
$values = ['left' => 1, 'right' => 2];
array_walk($values, static function (&$value, $key) {
    $value += 10;
    echo $key, "\n";
    inspect_walk_arguments(24);
});
var_dump($values);
