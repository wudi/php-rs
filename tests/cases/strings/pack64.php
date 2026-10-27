<?php
// unpack's 'i' is a machine int (sign-extended from 32 bits) while 'I' is
// unsigned; pack() converts through zval_get_long, which warns for floats
// that do not fit a long.
print_r(unpack("i", pack("i", -2147483647)));
print_r(unpack("I", pack("I", 4294967295)));
print_r(unpack("i", pack("i", -2147483648)));
var_dump(pack("Q", 0x8000000000000000) === pack("Q", -9223372036854775808));
