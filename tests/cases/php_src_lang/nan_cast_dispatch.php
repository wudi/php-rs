<?php
// php-src engine test: type_coercion/nan_to_other.phpt
set_error_handler(function ($severity, $message) { echo $message, "\n"; });
$nan = fdiv(0, 0);
var_dump((bool) $nan, (array) $nan);
function castNan($value) {
    var_dump((bool) $value, (array) $value);
}
castNan($nan);
