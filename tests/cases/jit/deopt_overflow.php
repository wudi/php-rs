<?php
declare(strict_types=1);

// 1. Signed int overflow inside OSR loop (Add / AssignOp +=)
$v = PHP_INT_MAX - 100;
for ($i = 0; $i < 150; $i++) {
    $v += 1;
}
var_dump($v);

// 2. Signed int overflow inside leaf JIT function (PostInc)
function inc_past_max(int $start, int $steps) {
    $x = $start;
    for ($i = 0; $i < $steps; $i++) {
        $x++;
    }
    return $x;
}
var_dump(inc_past_max(PHP_INT_MAX - 50, 100));

// 3. Signed int overflow in Mul inside leaf JIT function
function mul_loop(int $n) {
    $x = 1;
    for ($i = 0; $i < $n; $i++) {
        $x *= 10;
    }
    return $x;
}
var_dump(mul_loop(20));

// 4. Signed int underflow in Sub inside leaf JIT function
function sub_past_min(int $start, int $steps) {
    $x = $start;
    for ($i = 0; $i < $steps; $i++) {
        $x -= 1;
    }
    return $x;
}
var_dump(sub_past_min(PHP_INT_MIN + 50, 100));

// 5. Overflow in recursive function (falls back to interpreter seamlessly)
function rec_double(int $n, int $v) {
    if ($n <= 0) {
        return $v;
    }
    return rec_double($n - 1, $v + $v);
}
for ($k = 0; $k < 20; $k++) {
    $r = rec_double(5, 1);
}
var_dump(rec_double(65, 1));
