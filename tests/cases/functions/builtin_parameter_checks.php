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

// Alternate fixed and variadic calls, then change the callback and scope.
class CallbackArgument {
    public function __invoke($value) { return $value + 1; }
    private function encodeMatch(array $match): string { return rawurlencode($match[0]); }
    public function encode(string $text): string {
        return preg_replace_callback('/[ &]/', [$this, 'ENCODEMatch'], $text);
    }
}
$callback = new CallbackArgument;
$suffix = '!';
$append = function ($value) use ($suffix) { return $value . $suffix; };
for ($i = 0; $i < 160; ++$i) {
    $encoded = $callback->encode('tea & coffee');
    $mapped = array_map($append, ['key' => 'value']);
    $filtered = array_filter([0, 1], fn($n) => $n > 0);
}
var_dump($encoded, $mapped, $filtered, array_map($callback, [1, 2]));
var_dump(array_map(null, [1], [2, 3]), array_map(null, ['key' => 'a']));
var_dump(array_map(array: ['abc'], callback: 'strlen'));
var_dump(is_callable([$callback, 'encodeMatch'], false, $name), $name);
foreach ([[$callback, 'encodeMatch'], new stdClass] as $invalid) {
    try {
        array_map($invalid, []);
    } catch (TypeError $e) {
        echo $e->getMessage(), "\n";
    }
}
try {
    array_map($append, 'bad');
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

// Stop a packed map at the first conversion. It can change later references.
class MappingText {
    public function __construct(private mixed &$later) {}
    public function __toString(): string {
        echo "mapping conversion\n";
        $this->later = "changed!";
        return "a+b";
    }
}
$encode = static fn($v): string => urlencode((string) $v);
$field = static fn(array $row): string => strtoupper($row['name']);
for ($i = 0; $i < 32; ++$i) {
    $strings = array_map($encode, ['apple pie', 'a/b', '0', '']);
    $fields = array_map($field, [['name' => 'ok'], ['name' => 'also']]);
}
$later = 'old';
var_dump($strings, $fields, array_map($encode, ['a b', new MappingText($later), &$later]));
var_dump(array_map($field, [['name' => &$later], ['name' => 12]]));
set_error_handler(static function ($level, $message) {
    echo $message, "\n";
    throw new RuntimeException('missing');
});
try {
    array_map($field, [['name' => 'first'], [], ['name' => 'last']]);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
restore_error_handler();
var_dump(array_map($field, [['name' => 'after']]));
