<?php
function checked_rope(string $label, int $number, float $ratio, bool $flag): string {
    $text = (string) $number;
    return "<{$label}|{$text}|{$ratio}|{$flag}>";
}

function checked_rope_osr(int $count): string {
    hrtime(true);
    $out = "";
    for ($i = 0; $i < $count; ++$i) {
        $part = "{$i},{$i};";
        $out .= $part;
    }
    return $out;
}

$rope = 'checked_rope';
for ($i = 0; $i < 24; ++$i) {
    $rope("A\0\xff", -3, 2.5, true);
}
echo bin2hex($rope("A\0\xff", -3, 2.5, true)), "\n";
echo bin2hex($rope("B\0\xff", 3, NAN, false)), "\n";
$built = checked_rope_osr(100);
var_dump(strlen($built), substr($built, 0, 12), substr($built, -12));
