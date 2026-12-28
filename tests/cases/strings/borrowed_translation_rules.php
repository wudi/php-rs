<?php
declare(strict_types=1);

function renderBytes(string $s, array $rules): string {
    return bin2hex(strtr($s, $rules));
}

$rules = ["\0" => "\xff", "\xff" => "é\0", '!' => ''];
for ($i = 0; $i < 120; ++$i) {
    $value = renderBytes("!\0\xff!", $rules);
}
var_dump($value);
$sparse = ['x' => 'unused', "\0" => "\xff", 'y' => '', "\xff" => "é\0", '!' => ''];
unset($sparse['x'], $sparse['y']);
foreach ([$rules, $sparse, ['!' => '', "\0" => ''], ['!' => '!!', "\0" => '!']] as $map) {
    foreach (['', 'safe', "p\0q", '!!', "\0!\xff!\0", "é\xff"] as $input) {
        echo renderBytes($input, $map), "\n";
    }
}
unset($sparse["\xff"]);
var_dump(renderBytes("!\xff\0", $sparse));
$replacement = 'a';
$rules = ['b' => &$replacement, 'a' => 'b'];
var_dump(renderBytes('abba', $rules));
$replacement = 'xy';
var_dump(renderBytes('abba', $rules));
set_error_handler(static function ($level, $message) {
    echo $message, "\n";
    return true;
});
var_dump(renderBytes('xa', ['x' => 'a', '' => 'ignored', 'a' => 'c']));
restore_error_handler();
var_dump(renderBytes('aaa', ['a' => 'b', 'aa' => 'X']));
