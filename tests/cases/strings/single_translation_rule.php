<?php
declare(strict_types=1);

function applyRules(string $text, array $rules): string {
    return bin2hex(strtr($text, $rules));
}

$rules = ['_' => 'gone', "\xff" => 'é', '!' => 'gone', "\0" => ''];
unset($rules['_'], $rules['!']);
for ($i = 0; $i < 200; ++$i) {
    applyRules("x\0y", $rules);
}
foreach ([[], ['a' => "\0\xff"], ['b' => 'a', 'c' => 'b']] as $add) {
    $rules += $add;
    foreach (array_keys($rules) as $key) {
        foreach ([$key, $key.'x', 'x'.$key, 'x'.$key.'y', $key.$key] as $s) {
            echo applyRules($s, $rules), "\n";
        }
    }
}
$replacement = 'first';
$rules['a'] =& $replacement;
echo applyRules('xa', $rules), "\n";
$replacement = 'second';
echo applyRules('xa', $rules), "\n";
set_error_handler(static function ($level, $message) { echo $message, "\n"; });
echo applyRules("a\0", ['' => 'ignored', 'a' => 'x']), "\n";
restore_error_handler();

foreach ([[0, 1], [2, -1], [-1, 1], [100, 0], [-100, 100]] as [$start, $len]) {
    foreach (['', "\0\xff"] as $replacement) {
        echo bin2hex(substr_replace("é\0xyz", $replacement, $start, $len)), "\n";
    }
}
