<?php
// Literal operands exercise compiler folding; parameters exercise the VM.
const FOLDED_AND = "ABC\0\xff" & "xy\xff";
const FOLDED_OR = "ABC\0\xff" | "xy\xff";
const FOLDED_XOR = "ABC\0\xff" ^ "xy\xff";
function bit_results(string $left, string $right): array {
    $alias = $left;
    $or = $left;
    $or |= $right;
    $and = $left;
    $and &= $right;
    $xor = $left;
    $reference =& $xor;
    $reference ^= $right;
    return [$left & $right, $left | $right, $left ^ $right, ~$left,
        $and, $or, $xor, $left, $alias];
}
echo bin2hex(FOLDED_AND), ':', bin2hex(FOLDED_OR), ':', bin2hex(FOLDED_XOR), "\n";
$binary = '';
for ($i = 0; $i < 256; ++$i) $binary .= chr($i);
foreach ([['', ''], ['', 'tail'], ['tail', ''], ["ABC\0\xff", "xy\xff"],
    [$binary, strrev($binary)], [str_repeat($binary, 33), "\0\xffx"]] as [$left, $right]) {
    foreach (bit_results($left, $right) as $result) {
        echo strlen($result), ':', hash('sha256', $result), "\n";
    }
}
set_error_handler(function ($level, $message) { echo $level, ':', $message, "\n"; });
foreach (['', 'a', 'z', 'Z', 'zz', 'ZZ99', 'Az9', 'a9', '9', '99', '!z', "\xffz"] as $value) {
    $original = $value;
    $post = $value++;
    echo bin2hex($original), ':', bin2hex((string) $post), ':', bin2hex((string) $value), "\n";
}
restore_error_handler();
foreach ([PHP_INT_MIN, -100, -1, 0, 1, 100, PHP_INT_MAX] as $value) {
    $alias =& $value;
    echo (string) $alias, ':', "$alias", ':', '' . $alias, "\n";
    $object = (object) [$value => 'value'];
    var_dump(array_keys((array) $object));
    unset($alias);
}
$keys = [PHP_INT_MAX => 1, 0 => 2, PHP_INT_MIN => 3, -100 => 4];
ksort($keys, SORT_STRING);
var_dump(array_keys($keys));
