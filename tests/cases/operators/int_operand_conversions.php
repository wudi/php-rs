<?php
// zendi_try_get_long: string operands of the integer operators saturate and
// then report the loss as a float-*string* deprecation (zend_operators.c).
set_error_handler(function ($no, $str) {
    echo "err: $str\n";
});
var_dump("1.5" | 1);
var_dump("1.0E+42" % 7);
var_dump("-1.0E+42" >> 1);
var_dump("1.5" & 3);
var_dump(1.5 << 1);
