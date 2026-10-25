<?php
// array_change_key_case: integer keys are kept, string keys are folded with
// ASCII case conversion (zend_string_tolower/toupper, array.c:4981).
var_dump(array_change_key_case(['AB' => 1, 5 => 2, 'Cd' => 3]));
var_dump(array_change_key_case(['AB' => 1, 'ab' => 2], CASE_UPPER));
var_dump(array_change_key_case(['ONE' => 1, 'one' => 3, 'One' => 4]));
var_dump(array_change_key_case([], CASE_UPPER));
