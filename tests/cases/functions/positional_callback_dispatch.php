<?php
declare(strict_types=1);

class Substitution {
    private function word(array $match): string {
        $trace = debug_backtrace(0, 2)[1];
        return $match[0] . ':' . $trace['function'] . ':' . count($trace['args']);
    }
    public function apply(string $text): string {
        return preg_replace_callback('/[a-z]/', [$this, 'word'], $text);
    }
    public function __call($name, $args) {
        return $name . '-' . $args[0][0];
    }
}

function applyRows(array $rows, Substitution $sub): array {
    return array_map(static function ($s) use ($sub) {
        return $sub->apply($s);
    }, array_filter($rows, static fn($s) => $s !== ''));
}
$sub = new Substitution;
for ($i = 0; $i < 120; ++$i) {
    $mapped = applyRows(['a', '', '12', 'bc'], $sub);
}
var_dump($mapped, preg_replace_callback('/./', [$sub, 'missing'], 'x'));
var_dump(preg_replace_callback('/nomatch/', [$sub, 'missing'], 'abc'));
try {
    preg_replace_callback('/nomatch/', [new stdClass, 'missing'], 'abc');
} catch (TypeError $e) {
    echo get_class($e), "\n";
}

// Keep the first argument reserved across a nested exception and later calls.
function collect($first, $second) {
    return func_get_args();
}
try {
    collect('pending', array_map(static fn($s) => throw new Exception($s), ['stop']));
} catch (Exception $e) {
    echo $e->getMessage(), ' ', $e->getTrace()[1]['function'], "\n";
}
$search = 'array_search';
$alias = 'b';
$items = ['a', &$alias];
var_dump(collect($search(strtolower('B'), $items, true), strlen(implode('', $items)), ...range(1, 9)));
var_dump(array_filter($items, static fn($key) => $key === 1, ARRAY_FILTER_USE_KEY));

// A generator retains its own arguments after the original caller returns.
function delayed($first, $second) {
    yield $first;
    yield $second;
}
$generator = delayed($items, $sub->apply('x'));
unset($items);
var_dump(iterator_to_array($generator));
