<?php
function wrapped_count(array $value): int {
    return count($value);
}

function wrapped_count_any($value) {
    return count($value);
}

var_dump(wrapped_count([1, 2, 3]), wrapped_count_any([4, 5]));
var_dump(wrapped_count_any(1));
