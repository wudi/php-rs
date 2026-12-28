<?php
declare(strict_types=1);
namespace CallLifetimes;

function array_filter($values, $callback) {
    return ['local', $callback($values[0])];
}

function run($callback, $values, $needle) {
    $mapped = array_map($callback, $values);
    return [
        \array_filter($mapped, static fn($s) => $s !== ''),
        array_filter($values, $callback),
        in_array($needle, $mapped, true),
        array_search($needle, $mapped, true),
    ];
}

$prefix = 'p';
$callback = static fn(string $s): string => $prefix . $s;
for ($i = 0; $i < 100; ++$i) {
    $result = run($callback, ['a', 'b'], 'pb');
}
var_dump($result);
$live = "a\0b";
$table = ['missing' => 'x', 'ref' => &$live, 'second' => "a\0b", 'empty' => ''];
unset($table['missing']);
foreach (['', "b\0b", "a\0c", hex2bin('610062'), 0, false] as $needle) {
    var_dump(in_array($needle, $table, true), array_search($needle, $table, true));
}
$live = 'new';
var_dump(array_search("a\0b", $table, true));

$trace = static function ($value) {
    $frame = debug_backtrace(0, 2)[1];
    echo $frame['function'], ' ', count($frame['args']), "\n";
    if ($value === 'stop') throw new \RuntimeException('stop');
    return $value;
};
try {
    run($trace, ['ok', 'stop', 'late'], 'ok');
} catch (\RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
$dynamic = 'array_map';
var_dump($dynamic(...[$trace, ['after']]), $dynamic(array: ['named'], callback: $trace));

// Leave a pending outer call on the stack while the inner callback suspends.
$fiber = new \Fiber(static function () {
    return implode('/', array_map(static fn($s) => \Fiber::suspend($s), ['a', 'b']));
});
var_dump($fiber->start(), $fiber->resume('first'));
$fiber->resume('second');
var_dump($fiber->getReturn());

$encode = static fn(string $s): string => rawurlencode($s);
var_dump(array_map($encode, ["x\0y", 'a b']), array_map($encode, ['key' => 'x/y']));

class Token {
    public function __construct(private string $label) {}
    public function __destruct() { echo "drop $this->label\n"; }
}
function collect($first, $second) { return $second; }
function fail() { throw new \RuntimeException('unwind'); }
function nested($throw) {
    return collect(new Token('outer'), collect(new Token('inner'), $throw ? fail() : 42));
}
foreach ([false, true, false] as $throw) {
    try {
        var_dump(nested($throw));
    } catch (\Throwable $e) {
        echo $e->getMessage(), "\n";
    }
}

function bind(&$value, $suffix) { $value .= $suffix; }
bind($out, 'a');
bind(...[&$out, 'b']);
var_dump($out);
try {
    str_repeat('abc', '2');
} catch (\TypeError $e) {
    echo $e->getMessage(), "\n";
}
