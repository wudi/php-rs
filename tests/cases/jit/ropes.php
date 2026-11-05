<?php
// PHP 8.5 compiles a `.` chain into a rope: ROPE_INIT converts the first
// operand to a string, each ROPE_ADD appends another. A string operand is its
// own text, so it is shared, not copied.
function chain($n) {
    return "v" . $n . "!" . ($n * 2) . "-";
}
function operands($x, $y) {
    $s = $x . $y;
    $t = $s . "|" . $s;
    return $t . $x;
}
function loop_chain($n) {
    $s = "";
    for ($i = 0; $i < $n; $i++) { $s = "k" . $i . ","; }
    return $s;
}
function chain_then_append($n) {
    $s = "x" . $n;
    $s .= "y" . $n;
    return $s;
}
function call_in_chain($arr) {
    return "n=" . count($arr) . " f=" . 1.5;
}
function int_chain($n) {
    $s = $n . "";
    return $s . $s;
}
function chain_echo($n) {
    $s = "a" . $n;
    echo $s, "\n";
    return $s;
}
// an array in a chain reports the conversion warning, so this body stays in
// the interpreter
function chain_array($arr) {
    return "a" . $arr;
}

var_dump(chain(3), operands("p", "q"));
var_dump(loop_chain(4), chain_then_append(5));
var_dump(call_in_chain([1, 2, 3]), int_chain(7));
var_dump(chain_echo(9));
var_dump(chain_array([1]));
