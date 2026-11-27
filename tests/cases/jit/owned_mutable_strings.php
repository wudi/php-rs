<?php
function mutable_checks(string $s): string {
    $snapshot = $s;
    $s .= $s;
    $n = strlen($s);
    $s .= ':' . $n . ':' . (int)(bool)$s;
    return $snapshot . '|' . $s;
}
function mutable_deopt(string $a, string $b, string $c, string $d, string $e, int $n): string {
    $v = intdiv(7, $n); // Deopt before any of the five moved string owners is written.
    $a .= 'a'; $b .= 'b'; $c .= 'c'; $d .= 'd'; $e .= 'e';
    return $a . $b . $c . $d . $e;
}
function return_input(string $s): string { return $s; }
function return_literal(): string { return "\x00\xff"; }
$input = "\x00\xff0";
for ($i = 0; $i < 80; $i++) {
    $result = mutable_checks($input);
    $five = mutable_deopt('A', 'B', 'C', 'D', 'E', 1);
    $same = return_input($input);
    $literal = return_literal();
}
echo bin2hex($result), "\n", $five, "\n", bin2hex($same), ':', bin2hex($literal), "\n";
try { mutable_deopt('A', 'B', 'C', 'D', 'E', 0); }
catch (DivisionByZeroError $e) { echo $e->getMessage(), "\n"; }
echo bin2hex($input), "\n";
