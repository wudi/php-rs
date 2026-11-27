<?php
function inline_measure(string $s): int { return strlen($s) + (int)(bool)$s; }
function inline_left(array $r): string { return 'A-' . $r['left']; }
function inline_right(array $r): string { return 'B-' . $r['right']; }
function inline_pair(int $n, array $r): string {
    $out = '';
    for ($i = 0; $i < $n; $i++) {
        $out .= inline_left($r) . '|' . inline_right($r) . ':' . $r['tail'] . ';';
    }
    return $out;
}
$s = ''; $sum = 0;
for ($i = 0; $i < 64; $i++) { $s .= 'x'; $sum += inline_measure($s); }
$r = ['left' => 'L', 'right' => 'R', 'tail' => 'T'];
for ($i = 0; $i < 80; $i++) $pair = inline_pair(3, $r);
echo $sum, "\n", $pair, "\n", strlen($s), "\n";
function inline_literal_flag(): string { return "abcdefgh"; }
for ($i = 0; $i < 80; $i++) $flagged = inline_literal_flag();
// The CLI reference interns these literals; HTTP reports SAPI-specific refcounts.
if (PHP_SAPI === 'cli') debug_zval_dump($flagged);
function inline_conditional_copy(string $s, bool $change): string {
    if ($change) $s .= '!';
    return $s;
}
for ($i = 0; $i < 80; $i++) {
    $unchanged = inline_conditional_copy('ijklmnop', false);
    $changed = inline_conditional_copy('qrstuvwx', true);
}
if (PHP_SAPI === 'cli') debug_zval_dump($unchanged);
echo $changed, "\n";
