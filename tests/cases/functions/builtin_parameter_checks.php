<?php
// Warm the same declarations with different arities and reference contents.
function countParts($text, $offset) {
    return [substr_count($text, ','), substr_count($text, ',', $offset),
        substr_count($text, ',', 0, 4)];
}

function shiftPart(&$part) {
    return array_shift($part);
}

for ($i = 0; $i < 160; ++$i) {
    countParts('a,b,c', 0);
    $part = [4, 5];
    shiftPart($part);
    preg_replace('/a/', 'b', 'a');
}

var_dump(countParts('a,b,c,d', '2'), substr_count('a,b,c', ',', length: 3));
$alias =& $part;
var_dump(shiftPart($alias), $part);
foreach ([false, null, 3, 'bad'] as $part) {
    try {
        shiftPart($alias);
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
    var_dump($part);
}
$alias = [7, 8];
var_dump(shiftPart($part), $alias);

foreach ([['abc', ','], ['abc', ',', 0, 2, 1], ['abc'], [[], ','], ['abc', ',']] as $args) {
    try {
        var_dump(substr_count(...$args));
    } catch (Error $e) {
        echo $e->getMessage(), "\n";
    }
}
var_dump(preg_replace('/x/', 'y', 'xx'), preg_replace('/x/', 'y', 'xx', count: $count), $count);
var_dump(preg_replace('/x/', 'y', 'xx', 1, $count), $count, preg_replace('/x/', 'y', 'xx'));

class StringArgument {
    public function __toString(): string {
        echo "converting\n";
        return "v," . substr_count("a,b,c", ",") . ",z";
    }
}
var_dump(countParts(new StringArgument, 0));
try {
    var_dump(hash_equals('1', 1));
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump(hash_equals('a', 'a'), hash_equals('b', 'a'));
