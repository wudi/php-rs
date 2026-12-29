<?php
function mapped(string $s, array $pairs): string {
    return strtr($s, $pairs);
}

$bytes = ["\0" => '!', "\xff" => "\0x", 'a' => 'ab', 'b' => '', '!' => 'a'];
$overlap = ['a' => 'b', 'abc' => 'A', 'ab' => 'B', 'abcd' => '', 'b' => 'a',
            'xy' => 'z', 'é' => 'e', "\0\xff" => 'binary'];
$gap = str_repeat('.', 300);
foreach ([$bytes, $overlap, array_reverse($overlap, true)] as $map) {
    foreach (["a\0b!\xff", "abcdabcaba", "éxy\0\xff", $gap . "ax", $gap] as $s) {
        $out = mapped($s, $map);
        echo strlen($out), ' ', bin2hex(substr($out, -16)), "\n";
    }
}
$unchanged = mapped($gap, $overlap);
$single = mapped($gap, [str_repeat('x', 3) => str_repeat('y', 4)]);
debug_zval_dump($gap, $unchanged, $single);
var_dump(mapped('12-3012x10', [1 => true, 12 => 37, -3 => false, '012' => null, 'x' => 0, 0 => 'z']));
set_error_handler(static function ($level, $message) { echo $level, ' ', $message, "\n"; });
var_dump(mapped('aba', ['' => 'ignore', 'a' => 7, 'ab' => 'long']));
var_dump(mapped('', ['' => 'ignore']), mapped('a', ['' => 'ignore']));
restore_error_handler();

$large = [];
for ($i = 0; $i < 256; ++$i) {
    $large[chr($i)] = dechex($i);
}
var_dump(mapped(" \x7f\x80\xfe\xff\0" . '90', $large));
$large += $overlap;
foreach ([63, 64, 65, 128] as $n) {
    $large[str_repeat('a', $n)] = "[$n]";
}
foreach ([62, 63, 64, 65, 127, 128, 129] as $n) {
    var_dump(mapped(str_repeat('a', $n) . 'abcd', $large));
}
foreach ([16, 17, 23, 24, 25, 31, 32, 33] as $n) {
    $s = str_repeat('.', $n - 1) . "\xff";
    echo bin2hex(strtr($s, ".\xff.", "y\0x")), "\n";
}
foreach (['aa', 'xaa', 'xaaaab', 'aabaabaa', 'abaab', 'zzzaab'] as $s) {
    var_dump(str_replace('aab', 'XYZ', $s, $count), $count, str_replace('aab', '', $s));
}

$unicode = str_repeat("é日😀", 2);
preg_match('//u', $unicode, $matches);
$line = str_repeat("é\u{2028}☃\u{2029}한", 2);
preg_match('//u', $line, $matches);
foreach ([0, JSON_UNESCAPED_UNICODE, JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_LINE_TERMINATORS,
          JSON_UNESCAPED_SLASHES, JSON_HEX_TAG | JSON_HEX_AMP | JSON_HEX_QUOT | JSON_HEX_APOS] as $flags) {
    foreach (["plain", $unicode, $line, "<>&'\"/\\\0\n\x1f", [$unicode => $line, 'x' => true],
              [[$unicode, 42, false, null], ['<key>' => ['a/b', '"']]]] as $value) {
        var_dump(json_encode($value, $flags), json_last_error());
    }
}
$line[1] = "\xff";
var_dump(json_encode($line, JSON_UNESCAPED_UNICODE), json_last_error());
foreach (["x\xffy", "\xed\xa0\x80", "\xe2\x82", "\xf4\x90\x80\x80"] as $bad) {
    foreach ([0, JSON_INVALID_UTF8_IGNORE, JSON_INVALID_UTF8_SUBSTITUTE,
              JSON_INVALID_UTF8_SUBSTITUTE | JSON_UNESCAPED_UNICODE, JSON_PARTIAL_OUTPUT_ON_ERROR] as $flags) {
        var_dump(json_encode($bad, $flags), json_last_error(), json_encode([$bad => [$bad]], $flags), json_last_error());
    }
}
try {
    json_encode("\xff", JSON_THROW_ON_ERROR);
} catch (JsonException $e) {
    var_dump($e->getCode(), json_encode('ok', JSON_THROW_ON_ERROR), json_last_error());
}
foreach ([228, 229, 230, 231, 4096] as $len) {
    var_dump(strlen(json_encode(str_repeat('x', $len))));
}
var_dump(json_encode('001', JSON_NUMERIC_CHECK), json_encode(['001', '3.5'], JSON_NUMERIC_CHECK));
