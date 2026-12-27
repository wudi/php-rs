<?php
// A scalar prefix must hand the first conversion back to the normal handler.
class TextValue {
    function __toString(): string {
        echo "convert\n";
        return " c ";
    }
}
$values = [" a ", "0", new TextValue, " d "];
var_dump(array_map("trim", $values));
var_dump(array_keys(array_filter(["first" => " ", "k" => "x", "last" => new TextValue], "trim")));
try {
    array_map("strtolower", ["ABC", "DEF", []]);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

// Read live aliases at each row and snapshot the whole row before warnings.
class Rows {
    function join($a, $b, $c) {
        return [$a, $b, $c, func_num_args()];
    }
}
var_dump(array_map([new Rows, "join"], [1, 2], ["x"], [true, false]));
$shared = 4;
$last = [&$shared, &$shared];
var_dump(array_map(function ($a, $b, $c, $d) use (&$shared) {
    ++$shared;
    return func_get_args();
}, [10, 20], [30], [40, 50], $last));
set_error_handler(function () use (&$shared) { echo "reference warning\n"; ++$shared; });
var_dump(array_map(static function (&$a, $b, $c, $d) { return [$a, $d]; },
    [1, 2], [3], [4], $last));
restore_error_handler();

// Leave the builtin and its count argument suspended across another match.
function replacements($subject) {
    $count = 99;
    $alias =& $count;
    $result = preg_replace_callback('/[ab]/', static function ($match) {
        $prefix = Fiber::suspend($match[0]);
        return $prefix . strtoupper($match[0]);
    }, $subject, -1, $count);
    return [$result, $alias];
}
$f = new Fiber('replacements');
$g = new Fiber('replacements');
var_dump($f->start("ab"), $g->start("b"), $f->resume("1"));
$g->resume("2");
$f->resume("3");
var_dump($f->getReturn(), $g->getReturn());
var_dump(preg_replace('/(a)/', '[$1]', 'aa', count: $count), $count);
var_dump(str_replace('a', 'b', 'aba', $count), $count);
var_dump(sprintf('%s%s%s%s%s%s%s%s%s%s', 'a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j'));

// Reference sends and exceptions must leave the next callback usable.
$items = ['a' => 1, 'b' => 2, 'c' => 3];
try {
    array_walk($items, static function (&$value, $key, $step) {
        $value += $step;
        if ($key === 'b') throw new RuntimeException($key);
    }, 10);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
var_dump($items, array_reduce($items, static fn($sum, $item) => $sum + $item, 0));
try {
    preg_replace_callback('/z/', [new Rows, 'absent'], 'abc');
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
