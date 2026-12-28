<?php
declare(strict_types=1);
namespace AdjacentRefs;

function ksort(&$value) {
    $value = 'local';
}

function collect($text, $flags) {
    $n = \preg_match_all('/([a-z])/', $text, $matches, $flags);
    return [$n, $matches];
}

function reorder(&$values) {
    $alias =& $values;
    \ksort($alias);
    return \array_pop($values);
}

function snapshots() {
    $a = ['a'];
    \array_push($a, $a);
    $s = 'abc';
    \preg_match_all('/./', $s, $s, PREG_SET_ORDER);
    \sscanf('12 34', '%d %d', $x, $y);
    \sscanf('56 78', '%d %d', $same, $same);
    return [$a, $s, $x, $y, $same];
}

for ($i = 0; $i < 120; ++$i) {
    $data = [5 => 'z', 1 => 'a'];
    $last = reorder($data);
    $outputs = snapshots();
    $captures = collect($i % 2 ? 'a-b' : '123', PREG_SET_ORDER);
}
var_dump($last, $data, $outputs, $captures, collect('123', PREG_PATTERN_ORDER));
ksort($data);
var_dump($data);

foreach (['1', [], PREG_SET_ORDER] as $flags) {
    try {
        var_dump(collect('x', $flags));
    } catch (\Throwable $e) {
        echo $e->getMessage(), ' in ', $e->getTrace()[0]['function'], "\n";
    }
}

function invalidSends() {
    try {
        \preg_match_all('/./', 'ab', 42, PREG_SET_ORDER);
    } catch (\Throwable $e) {
        echo $e->getMessage(), "\n";
    }
    $out = 'untouched';
    \set_error_handler(static function ($severity, $message) {
        throw new \ErrorException($message);
    });
    try {
        \preg_match_all('/./', 'ab', $out, $missingFlags);
    } catch (\Throwable $e) {
        echo $e->getMessage(), "\n";
    } finally {
        \restore_error_handler();
    }
    return $out;
}
var_dump(invalidSends(), invalidSends());
$alias =& $data;
try {
    reorder($alias);
} catch (\TypeError $e) {
    echo $e->getMessage(), "\n";
}
$data = ['b' => 2, 'a' => 1];
\ksort(array: $alias);
var_dump($data);
\preg_match_all(...['/./', 'xy', &$alias, PREG_SET_ORDER]);
var_dump($data);

function replaceWith($callback, &$count) {
    return \preg_replace_callback('/./', $callback, 'ab', -1, $count, 0);
}

$count = 0;
$callback = static function ($m) use (&$count) {
    $count = 41;
    $frame = \debug_backtrace(0, 2)[1];
    return $m[0] . ':' . $frame['function'] . ':' . \count($frame['args']);
};
var_dump(replaceWith($callback, $count), $count, replaceWith($callback, $count), $count);
try {
    replaceWith(static function ($m) {
        throw new \RuntimeException($m[0]);
    }, $count);
} catch (\RuntimeException $e) {
    echo $e->getMessage(), ' in ', $e->getTrace()[1]['function'], "\n";
}
var_dump($count);

function update(&$target, $snapshot, &$second) {
    $target++;
    $second += $snapshot;
    return [$target, $snapshot, $second];
}
function repeatAlias($v) {
    return update($v, $v, $v);
}
var_dump(repeatAlias(5), repeatAlias(8));

class Retired {
    public function __construct(private string $label) {}
    public function __destruct() { echo $this->label, "\n"; }
}
function dropResult() {
    $values = [new Retired('remaining'), new Retired('popped')];
    \array_pop($values);
    echo "after pop\n";
}
dropResult();
dropResult();
