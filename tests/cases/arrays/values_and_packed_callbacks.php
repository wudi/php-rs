<?php
// A dense list keeps its pointer. A list rebuilt after deletion starts at zero.
const WORDS = ['a', 'b', 'c'];
$literal = array_values(WORDS);
$literal[] = 'new';
var_dump(WORDS, $literal);

$list = WORDS;
next($list);
$shared = $list;
$values = array_values($list);
var_dump(key($values), current($values));
next($values);
$values[0] = 'copy';
$list[2] = 'source';
var_dump(key($list), key($values), $list, $values, $shared, WORDS);

$singleton = ['one'];
next($singleton);
$values = array_values($singleton);
var_dump(key($values), current($values));
$values[] = 'two';
var_dump($singleton, $values);

$tail = $hole = WORDS;
unset($tail[2], $hole[1]);
$empty = [9 => 'gone'];
unset($empty[9]);
$keys = 'array_keys';
foreach ([WORDS, $tail, $hole, ['k' => 'x', 4 => 'y'], $empty] as $source) {
    end($source);
    $values = array_values($source);
    var_dump(key($values), current($values), $keys($source));
    $source[] = 'original';
    $values[] = 'copy';
    var_dump($source, $values);
}

$shared = 'old';
$dense = [&$shared, 'second'];
$sparse = [&$shared, 'delete', 'last'];
unset($sparse[1]);
$copy = array_values($dense);
$renumbered = array_values($sparse);
$copy[0] = 'updated';
$renumbered[1] = 'changed';
var_dump($shared, $dense, $sparse, $renumbered);

// Unlike array_values, mapping an empty input preserves the append index.
$calls = [];
$wrap = static function ($value) use (&$calls) {
    $calls[] = $value;
    return "[$value]";
};
foreach ([$empty, $singleton, WORDS, $hole, ['k' => 'x', 4 => 'y']] as $input) {
    $mapped = array_map($wrap, $input);
    var_dump(key($mapped), current($mapped));
    $mapped[] = 'tail';
    var_dump($mapped);
}
var_dump($calls, array_map('strlen', ['abc']), array_map(null, $singleton));

// A scalar fast path must defer coercion to the ordinary callback.
var_dump(array_map('strlen', [new class {
    public function __toString(): string {
        echo "convert\n";
        return 'abc';
    }
}]));

$number = 4;
$refs = [&$number];
$ordinary = array_map(static fn($v) => $v, $refs);
$incremented = array_map(static function (&$v) { return ++$v; }, $refs);
var_dump($number, $ordinary, $incremented);
var_dump(array_map(static function ($v) use (&$number) {
    ++$number;
    return $v;
}, [0, &$number, &$number]));

foreach ([[2], [1, 2, 3]] as $input) {
    try {
        array_map(static function ($v) {
            echo "visit $v\n";
            if ($v === 2) throw new RuntimeException('stop');
            return $v;
        }, $input);
    } catch (RuntimeException $e) {
        echo $e->getMessage(), "\n";
    }
}

// Exercise each retained prefix length, including a rejection before the tail.
foreach ([0, 1, 3, 5, 6] as $skip) {
    $filtered = array_filter(range(0, 5), static fn($v) => $v !== $skip);
    $filtered[] = 'tail';
    var_dump($filtered);
}
