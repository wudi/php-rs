<?php
function checked_concat_segments(string $prefix, string $suffix, int $number, float $ratio, bool $flag): string {
    $bytes = $prefix . $suffix;
    $bytes = $bytes . $number;
    $bytes = $bytes . $flag;
    return $bytes . $ratio;
}

$build = 'checked_concat_segments';
$prefix = "A\0\xff";
for ($i = 0; $i < 24; ++$i) {
    $build($prefix, "B\0", -7, 2.5, true);
}
echo bin2hex($build($prefix, "B\0", -7, 2.5, true)), "\n";
echo bin2hex($build($prefix, "C\0", 4, NAN, false)), "\n";
echo bin2hex($prefix), "\n";
