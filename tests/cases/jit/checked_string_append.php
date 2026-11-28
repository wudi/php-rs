<?php
function checked_string_append(string $value, string $suffix, int $number, float $ratio, bool $flag): string {
    $saved = $value;
    $value .= $suffix;
    $value .= $number;
    $value .= $ratio;
    $value .= $flag;
    $value .= $saved;
    return $value;
}

function checked_string_self_append(string $value): string {
    $value .= "\0";
    $value .= $value;
    return $value;
}

$append = 'checked_string_append';
$selfAppend = 'checked_string_self_append';
$value = "A\0\xff";
for ($i = 0; $i < 24; ++$i) {
    $append($value, "B\0", -7, 1.25, true);
    $selfAppend($value);
}
echo bin2hex($append($value, "B\0", -7, 1.25, true)), "\n";
echo bin2hex($append($value, "C\0", 4, NAN, false)), "\n";
echo bin2hex($selfAppend($value)), "\n";
echo bin2hex($value), "\n";
