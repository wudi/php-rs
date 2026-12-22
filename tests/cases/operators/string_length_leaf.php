<?php
function inspect_length(string $value): int {
    return strlen($value);
}

function inspect_any($value) {
    return strlen($value);
}

var_dump(inspect_length('hello'), inspect_any('world'));
var_dump(inspect_any(123));
