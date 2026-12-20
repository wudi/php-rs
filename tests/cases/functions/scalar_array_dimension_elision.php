<?php
function scalar_array_dimension_target() {
    return [0];
}

function two_element_array_target() {
    return [0, 1];
}

$value = 3;
scalar_array_dimension_target()[0] = $value;
scalar_array_dimension_target()[1] = $value;
scalar_array_dimension_target()['0'] = $value;
two_element_array_target()[0] = $value;

// A used assignment result must retain the ordinary dimension semantics.
$assigned = scalar_array_dimension_target()[0] = $value;
var_dump($assigned);
