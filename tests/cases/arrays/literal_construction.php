<?php
class LiteralProbe {
    public function __construct(public string $label) {}
    public function __destruct() { echo "drop $this->label\n"; }
}
function literalInput($value) {
    echo "read $value\n";
    return $value;
}
function literalRows($v) {
    return [
        $v, 4 => $v + 1, $v + 2, '4' => $v + 3, '04' => $v, '-0' => $v,
        '-9223372036854775808' => $v, '9223372036854775808' => $v, $v + 4,
    ];
}
foreach ([1, 5] as $n) {
    $rows = literalRows($n);
    ['04' => $text, 4 => $number, 5 => $next, 6 => $last] = $rows;
    var_dump(array_keys($rows), $text, $number, $next, $last);
    [$first, [$second, $third]] = [$n, [$number, $text]];
    var_dump($first, $second, $third);
}
$source = [1, 2, 3];
[$source, $second, $third] = $source;
var_dump($source, $second, $third);
$x = 7;
$row = [&$x, $x, ...['name' => 1], 'name' => 2];
[$copy, &$alias] = $row;
$x = 9;
$alias = 10;
var_dump($copy, $row);
set_error_handler(function ($level, $message) { echo "$message\n"; });
[$found, $missing] = [$x];
var_dump($found, $missing);
restore_error_handler();
$row = ['key' => new LiteralProbe('first'), 'key' => literalInput(1), literalInput(2)];
var_dump($row);
$object = new ArrayObject();
$object['key'] = new LiteralProbe('object');
$object['key'] = 3;
$object[] = 4;
var_dump($object->getArrayCopy());
$max = PHP_INT_MAX;
try {
    $row = [$max => $x, new LiteralProbe('occupied')];
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
echo "done\n";
