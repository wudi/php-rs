<?php
function checked_string_queries(string $value, string $needle): int {
    $size = strlen($value);
    $value .= "A\0";
    $size += strlen($value);
    if ($value === "BA\0" && $value !== "0A\0") {
        $size += 10;
    }
    if (str_contains($value, $needle) && str_ends_with($value, "\0")) {
        $size += 20;
    }
    if (str_starts_with($value, "B")) {
        $size += 30;
    }
    return $size + strcmp($value, "CA\0") + ord($needle);
}
$query = 'checked_string_queries';
for ($i = 0; $i < 24; ++$i) {
    $query("B", "A");
}
var_dump($query("B", "A"), $query("B", "A\0"), $query("0", "A"));
