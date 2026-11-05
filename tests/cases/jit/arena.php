<?php
// The arena keeps everything one native call allocates until it returns, so a
// loop that discards a value every iteration would hold all of them. Past its
// budget the call deoptimises and the interpreter replays it, which frees as
// it goes - the same memory PHP uses.

function churn_str($n) {
    $s = "";
    for ($i = 0; $i < $n; $i++) { $s = "abc" . $i; }
    return $s;
}
function churn_arr($n) {
    $t = 0;
    for ($i = 0; $i < $n; $i++) { $t = [$i]; }
    return $t[0];
}
function append_stays_fast($n) {
    $s = "";
    for ($i = 0; $i < $n; $i++) { $s .= "ab"; }
    return strlen($s);
}
function accumulate($n) {
    $a = [];
    for ($i = 0; $i < $n; $i++) { $a[] = $i; }
    $s = 0;
    for ($i = 0; $i < $n; $i++) { $s += $a[$i]; }
    return $s;
}

var_dump(churn_str(400000));
var_dump(churn_arr(400000));
var_dump(append_stays_fast(200000));
var_dump(accumulate(200000));
