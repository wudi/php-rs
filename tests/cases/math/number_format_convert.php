<?php
// number_format's int path (math.c:1226) keeps the exact integer, doubles of
// >= 2^52 go through it too, and inf/nan come back from `%.*F`.
var_dump(number_format(9223372036854775807, 5));
var_dump(number_format(PHP_INT_MIN, 0));
var_dump(number_format(9223372036854775807, -19));
var_dump(number_format(4503599627370496.5, 2));
var_dump(number_format(250, -2), number_format(-250, -2), number_format(125, -1));
var_dump(number_format(1.5, 0), number_format(-1.5, 0), number_format(-0.0, 2));
var_dump(number_format(INF, 2), number_format(-INF, 2), number_format(NAN, 2));
var_dump(number_format(1234.5678, 2, ".", ""));
// base_convert trims both ends before the prefix check; fpow is plain pow();
// deg2rad/rad2deg use (x / 180) * PI, not to_radians
var_dump(base_convert(" 0xFF\t\n", 16, 10), base_convert("0b101", 2, 10));
var_dump(fpow(2, 10), fpow(-1, 0.5), deg2rad(180), rad2deg(M_PI));
