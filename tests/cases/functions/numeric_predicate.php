<?php
namespace Predicate {
    function inspect($s) {
        return is_numeric($s);
    }
    $values = ['1', "\t-0.7e+3 ", '1e-', "3\0", str_repeat('9', 2048), ''];
    foreach ($values as $value) {
        $copy =& $value;
        var_dump(inspect($value), \is_numeric($copy), \is_numeric(value: $value),
                 \is_numeric(...[$value]));
        unset($copy);
    }
    set_error_handler(function ($n, $msg) { echo $msg, "\n"; });
    var_dump(\is_numeric($missing));
    restore_error_handler();
    if (true) {
        function is_numeric($s) { return "custom $s"; }
    }
    var_dump(inspect('3'), \is_numeric('3'));
}
