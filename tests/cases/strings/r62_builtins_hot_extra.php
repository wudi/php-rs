<?php
// Exercise integer normalization, holes and sparse lengths above the word mask.
$map = [0 => 'zero', -1 => 'minus', '-0' => 'signed', '00' => 'pair', '+1' => 'plus',
        PHP_INT_MIN => 'min', PHP_INT_MAX => 'max', '9223372036854775808' => 'overflow'];
foreach ([1, 63, 64, 65, 92, 129, 257] as $len) {
    $map[str_repeat("\xff", $len)] = "[$len]";
}
for ($i = 0; $i < 40; ++$i) {
    $map["key$i"] = "<$i>";
}
unset($map['key11']);
var_dump(strtr('00 0 -0 +1 -1 ' . PHP_INT_MIN . ' ' . PHP_INT_MAX . ' 9223372036854775808', $map));
foreach ([64, 92, 128, 194, 258, 386] as $len) {
    var_dump(strtr("key11\0" . str_repeat("\xff", $len) . "key39", $map));
}

// An error handler may separate the map. References remain live during conversion.
$value = 'before';
$map['v'] = &$value;
$map[''] = 'ignored';
$map['vv'] = new class {
    public function __toString(): string {
        global $value;
        $value .= '!';
        return strtr($value, ['!' => '?', '?' => '!']);
    }
};
set_error_handler(function ($level, $message) use (&$map) {
    echo $level, ' ', $message, "\n";
    unset($map['vv'], $map['']);
});
var_dump(strtr('vvvvv', $map), strtr('vv', $map));
restore_error_handler();

foreach (["x", "aba", "\0x"] as $needle) {
    foreach (['', 'Y', 'abcde'] as $rep) {
        foreach (['aax', 'aaba', 'abaababa', "a\0x\0x", "a\0\0xb", str_repeat('a', 128)] as $s) {
            $out = str_replace($needle, $rep, $s, $count);
            var_dump($count, $out === str_replace($needle, $rep, $s), bin2hex(substr($out, -12)));
        }
    }
}
foreach (range(17, 32) as $len) {
    $s = str_repeat('a', $len);
    $s[15] = "\0";
    $s[16] = "\xff";
    echo bin2hex(strtr($s, "\0\xff", "\xffX")), "\n";
}

foreach (["한\u{d7ff}", "😀\u{2028}☃\u{2029}", "é/'&<>\n", str_repeat('é', 114), str_repeat('é', 115)] as $s) {
    preg_match('//u', $s);
    foreach ([0, JSON_UNESCAPED_LINE_TERMINATORS, JSON_PARTIAL_OUTPUT_ON_ERROR,
              JSON_HEX_TAG | JSON_HEX_AMP | JSON_HEX_APOS | JSON_UNESCAPED_SLASHES] as $extra) {
        $flags = JSON_UNESCAPED_UNICODE | $extra;
        var_dump(json_encode($s, $flags, 0), json_encode([$s => $s], $flags), json_last_error());
    }
}
$s = str_repeat("한", 3);
preg_match('//u', $s);
$s[1] = "\xa0";
foreach ([0, JSON_PARTIAL_OUTPUT_ON_ERROR, JSON_INVALID_UTF8_SUBSTITUTE, JSON_INVALID_UTF8_IGNORE] as $flags) {
    var_dump(json_encode($s, JSON_UNESCAPED_UNICODE | $flags), json_last_error());
}
