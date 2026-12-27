<?php
// Preserve live reference reads, argument order and fallback on reentry.
function addPair($x, $y) { return $x + $y; }
$a = [1, 2, 3];
$b = [10, 20, 30];
var_dump(array_map('addPair', $a, $b));
var_dump(array_map(fn(...$v) => $v, $a, ['a'], $b));
$shared = 4;
$refs = [&$shared, 8, &$shared];
$result = array_map(function ($x, $y) use (&$shared) {
    $shared++;
    return [$x, $y, func_get_args()];
}, $refs, $b);
var_dump($result, $shared);
$rows = array_map(null, $refs, ['k' => 'v']);
$shared = 11;
var_dump($rows);
set_error_handler(function ($level, $message) { echo $level, ' ', $message, "\n"; });
var_dump(array_map(function (&$x) { return ++$x; }, $a), $a);
restore_error_handler();
class CallbackProxy {
    function __call($name, $args) { return [$name, $args]; }
}
var_dump(array_map([new CallbackProxy, 'zip'], [1, 2], [3]));
$events = [];
try {
    array_map(function ($x) use (&$events) {
        $events[] = array_map(fn($y) => $x + $y, [$x]);
        if ($x === 2) throw new Exception('stop');
    }, $a);
} catch (Exception $e) { echo $e->getMessage(), "\n"; }
var_dump($events);

// A miss after warmup must still run the original send and any user code once.
function convertField($row, $key) { return trim($row[$key]); }
function hasField($line, $names) {
    return in_array(urldecode(explode(':', $line)[0]), $names, true);
}
class FieldText {
    public function __toString(): string { echo "convert\n"; return ' text '; }
}
for ($i = 0; $i < 128; ++$i) {
    convertField(['a' => ' x '], 'a');
    hasField('a+b:c', ['a b']);
}
$s = ' s ';
$fields = ['s' => &$s, 'v' => new FieldText, 'i' => 42];
var_dump(array_map('trim', $fields), array_filter([' ', '0', ' x '], 'trim'));
var_dump(convertField($fields, 's'), convertField($fields, 'v'), convertField($fields, 'i'));
set_error_handler(function ($level, $message) { echo $level, ' ', $message, "\n"; });
var_dump(convertField([], 'missing'));
restore_error_handler();
var_dump(hasField('a+b:c', ['a b']), hasField('a+b:c', ['a+b']),
    hasField(str_repeat('x', 129) . ':z', ['x']), hasField(new FieldText, [' text ']));
try { hasField('k:v', 1); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { array_map('trim', [' a ', []]); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
