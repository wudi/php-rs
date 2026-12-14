<?php
function classifyCase($subject, $probe) {
    $loose = '-';
    switch ($subject) {
        case $probe: $loose = 'probe'; break;
        case '001': $loose = 'number'; break;
        case 'x': $loose = 'letter'; break;
        case null: $loose = 'null'; break;
    }
    $strict = match ($subject) {
        $probe => 'probe', '001' => 'number', 'x' => 'letter',
        null => 'null', default => '-'
    };
    return [$loose, $strict];
}
function caseEffects($a, &$seen) {
    switch (true) {
        case (++$seen === $a): return 'first';
        case (++$seen === $a): return 'second';
        default: return match (true) {
            (++$seen === $a) => 'third', default => 'last'
        };
    }
}
function takeValue($v) { return $v; }
function takeReference(&$v) { return ++$v; }
function sendOffset($fn, $a, $k) { return [$fn($a[$k]), $a[$k] ?? 'absent']; }
function sizes($s, $a) { return [strlen($s), strlen($s . "!"), count($a), sizeof($a)]; }
for ($i = 0; $i < 100; ++$i) {
    classifyCase($i, -1);
    $seen = 0;
    caseEffects($i, $seen);
    sendOffset('takeValue', ['x' => 7], 'x');
    sizes('warm', [2, 3]);
}
foreach ([['1', '01'], ['001', 1], ['x', 'y'], [null, false], [true, 2],
          [1.5, 1.5], [NAN, NAN], [[1], [1]], [false, '0']] as [$a, $b]) {
    echo json_encode(classifyCase($a, $b)), "\n";
}
foreach ([1, 2, 3, 4] as $i) {
    $seen = 0;
    echo caseEffects($i, $seen), ' ', $seen, "\n";
}
$x = 40;
$a = ['x' => &$x, 3 => 'index', '03' => 'text'];
var_dump(sendOffset('takeValue', $a, 'x'), sendOffset('takeReference', $a, 'x'), $x);
var_dump(sendOffset('takeValue', $a, '3'), sendOffset('takeValue', $a, '03'));
set_error_handler(function ($n, $message, $file, $line) {
    echo $message, ' line ', $line, "\n";
    throw new Exception('missing');
});
try { sendOffset('takeValue', $a, 'none'); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
restore_error_handler();
class OffsetBox extends ArrayObject {
    function offsetGet(mixed $key): mixed {
        echo 'get ', $key, "\n";
        return parent::offsetGet($key);
    }
    function count(): int { echo "count\n"; return 8; }
}
$box = new OffsetBox(['x' => 1]);
var_dump(sendOffset('takeValue', $box, 'x'), sizes("a\0b", $box));
$sparse = [1, 2, 3];
unset($sparse[0]);
var_dump(sizes("a\0b", $sparse));
