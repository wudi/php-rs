<?php
declare(strict_types=1);

// Live rule ordinals differ from bucket indices. Replacements can contain
// other keys and can split a UTF-8 sequence without rescanning the result.
$rules = ['!' => 'skip', 'a' => 'b', '?' => 'skip', 'b' => '', "\0" => "a\0", "\xa9" => 'X'];
unset($rules['!'], $rules['?']);
foreach ([4, 3, 2] as $size) {
    foreach (['', 'z', 'a', 'b', "z\0z", 'aba', "a\0b", "é", str_repeat('z', 100) . 'ba'] as $s) {
        echo $size, ' ', bin2hex(strtr($s, $rules)), "\n";
    }
    array_pop($rules);
}
$value = 'one';
$rules['a'] =& $value;
var_dump(strtr('a', $rules));
$value = 'two';
var_dump(strtr('a', $rules));
$rules['b'] = new class {
    public function __toString(): string { throw new RuntimeException('converted'); }
};
var_dump(strtr('a', $rules));
try {
    strtr('b', $rules);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
set_error_handler(static function ($level, $message) { echo $message, "\n"; });
var_dump(strtr('apple', ['' => 'ignored', 'ap' => 'pair', 'a' => 'single']));
restore_error_handler();
