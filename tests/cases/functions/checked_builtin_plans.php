<?php
declare(strict_types=1);

function mapRows($callback, array $rows): array {
    return array_map($callback, $rows);
}

$decode = static fn($s): string => rawurldecode((string) $s);
$encode = static fn(string $s): string => urlencode($s);
for ($i = 0; $i < 120; ++$i) {
    mapRows($decode, ['%2B']);
    mapRows($encode, ['a b', '+']);
}
$empty = [19 => 'gone'];
unset($empty[19]);
foreach ([$empty, ['%00'], ['%2B', 'a+b'], ['%20', 'b', 'c'], [1 => 'one'], ['s' => ' ']] as $row) {
    $out = mapRows($decode, $row);
    $out[] = 'next';
    var_dump($out, mapRows($encode, $row), $row);
}

class EncodedText {
    public function __toString(): string {
        echo "converted\n";
        return '%21';
    }
}
$alias = '%23';
var_dump(mapRows($decode, [new EncodedText]), mapRows($decode, ['%41', new EncodedText]));
var_dump(mapRows($decode, [&$alias, 42]), $alias);
try {
    mapRows($encode, ['ok', []]);
} catch (TypeError $e) {
    var_dump(array_column($e->getTrace(), 'function'));
}
$seen = [];
$result = mapRows(static function ($s) use (&$seen) {
    $seen[] = debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 2)[1]['function'];
    return strtoupper($s);
}, ['a']);
var_dump($seen, $result, array_filter($result, static fn($s) => $s === 'A'));
var_dump(array_map(null, $result), array_map(null, $result, ['b', 'c']));
var_dump(array_filter(['', 'a', 0, 2], null, ARRAY_FILTER_USE_KEY));

parse_str('a=1&b=2', $parsed);
var_dump(array_replace($parsed, ['a' => 3]), $parsed);
var_dump(preg_match_all('/z/', 'abc', $matches, PREG_SET_ORDER), $matches);
var_dump(preg_replace('/a/', 'A', 'aba', -1, $count), $count);
var_dump(preg_replace_callback('/[a-z]/', static fn($m) => strtoupper($m[0]), 'ab', 1, $count), $count);
try {
    array_map('undefined_transform', []);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
