<?php
// ECHO in a compiled body: the text is buffered until the call really returns,
// so a deopt - whose replay in the interpreter re-runs the body - cannot print
// it twice.

function e1($n) {
    echo "n=", $n, "\n";
    echo $n * 2, " ", 1.5, " ", true, "|";
    return $n;
}
function eloop($n) {
    for ($i = 0; $i < $n; $i++) { echo $i, ","; }
    echo "\n";
}
// a deopt after the echo discards the buffered text, and the interpreter's
// replay prints it once
function edeopt($n) {
    echo "before ";
    return 10 / ($n - $n);
}
// a call the callee table cannot resolve deopts the whole body the same way
function eapart($n) {
    echo "a";
    $unused = $n;
    return strlen("x") + $unused;
}
function ecallee($n) {
    echo "[";
    edeopt2($n);
    echo "]";
    return 1;
}
function edeopt2($n) {
    echo $n;
    return $n + 1;
}
// an array's text form reports a warning, so this body stays in the interpreter
function earr() {
    $a = [1, 2];
    echo $a;
    return 0;
}
function estr($s) { echo "s=", $s, ";"; return strlen($s); }
function efloat($x) { echo $x, "|", $x / 3, "\n"; return 0.0; }

e1(4);
headers_sent($file, $line);
var_dump(basename($file), $line);
eloop(5);
try { edeopt(3); } catch (DivisionByZeroError $e) { echo "caught\n"; }
ecallee(7);
echo "\n";
eapart(2);
echo "\n";
ob_start();
e1(9);
$got = ob_get_clean();
echo "buffered:";
echo $got;
estr("hello");
echo "\n";
efloat(1.25);
ob_start(static fn ($data) => "[$data]", 1);
eloop(2);
ob_end_flush();
echo "\n";
earr();
