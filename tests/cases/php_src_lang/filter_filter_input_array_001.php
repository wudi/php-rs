<?php
$args = [
    "c" => [
        "flags" => FILTER_NULL_ON_FAILURE,
    ]
];

var_dump(filter_input_array(INPUT_GET, $args, true));
$_GET['c'] = 'assigned by PHP';
var_dump(filter_input_array(INPUT_GET, $args, true));
var_dump(filter_has_var(INPUT_GET, 'c'));
var_dump(filter_var_array($_GET, $args));
?>
