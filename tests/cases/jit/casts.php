<?php
// CAST_LONG, CAST_DOUBLE and CAST_STRING next to CAST_BOOL. An int, bool and
// float convert without help; a string's numeric value needs the
// interpreter's parser, so such a body stays there.
function to_int($x) { return (int)$x; }
function to_float($x) { return (float)$x; }
function to_str($x) { return (string)$x; }
function to_bool($x) { return (bool)$x; }
function mixed_casts($n) {
    $s = (string)($n * 2);
    $f = (float)$n / 4;
    $i = (int)($f * 3);
    $b = (bool)$i;
    return $s . "|" . $f . "|" . $i . "|" . $b;
}
function float_sum($n) {
    $t = 0.0;
    for ($i = 0; $i < $n; $i++) { $t += (float)$i; }
    return $t;
}
function str_lens($n) {
    $c = 0;
    for ($i = 0; $i < $n; $i++) { $c += strlen((string)$i); }
    return $c;
}

var_dump(to_int(3), to_int(2.9), to_int(true));
var_dump(to_float(2), to_float(1.5), to_float(true));
var_dump(to_str(7), to_str(1.25), to_str(false), to_str(true), to_str("x"));
var_dump(to_bool(0), to_bool(-1), to_bool(0.0), to_bool(0.5), to_bool(""), to_bool("a"));
var_dump(mixed_casts(5));
var_dump(float_sum(4), str_lens(100));
