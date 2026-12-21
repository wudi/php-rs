<?php
function wrapped_string($value): bool {
    return is_string($value);
}

function wrapped_int($value): bool {
    return is_int($value);
}

function wrapped_array($value): bool {
    return is_array($value);
}

var_dump(wrapped_string('x'), wrapped_string(1));
var_dump(wrapped_int(1), wrapped_int(1.5));
var_dump(wrapped_array([]), wrapped_array(null));
