<?php
// Keep the first key and value, including the distinction between 0 and -0.
$values = [99 => 0, 'first' => '0', -1 => '-0', 'zero' => 0.0, false, null, '', true, 1, '01', '1', '1.00'];
$bytes = ["a\0b", "a\0c", "a\0b", "a", "A", "\xff", "\x00", ""];
foreach ([$values, $bytes, [...range(0, 80), ...$values]] as $a) {
    echo bin2hex(serialize(array_unique($a))), "\n";
    echo bin2hex(serialize(array_diff($a, [null, '1'], $bytes, [false, '01']))), "\n";
}
$ids = [PHP_INT_MAX, PHP_INT_MAX - 1, PHP_INT_MIN, 0, -1, -1];
foreach (range(1, 96) as $i) $ids['k' . $i] = $i % 47;
unset($ids['k4']);
foreach ([SORT_REGULAR, SORT_STRING] as $flags) {
    echo json_encode(array_unique($ids, $flags)), "\n";
    echo json_encode(array_unique([...$ids, '04', 3.0, '1e1'], $flags)), "\n";
}
$shared = 37;
$items = ['ref' => &$shared] + range(0, 90);
$unique = array_unique($items);
$difference = array_diff($items, range(40, 120));
$shared = 300;
var_dump($unique['ref'], $difference['ref'], isset($unique[37]));
class StringKey {
    function __construct(public string $name, public string $key) {}
    function __toString(): string {
        echo $this->name, "\n";
        if ($this->key === '!') throw new Exception('stop');
        return $this->key;
    }
}
$a = new StringKey('a', '123');
$b = new StringKey('b', '123');
$c = new StringKey('c', '!');
var_dump(array_keys(array_unique([$a, $b, '123', 123])));
var_dump(array_keys(array_diff([$a, 123], [$b])));
var_dump(array_diff([$a], [$b, $c]));
try { array_unique([$a, $b, $c, $a]); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
try { array_diff([$a, 123], [$b, $c], [$a]); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
// A singleton is returned without stringifying its element.
var_dump(array_keys(array_unique(['only' => $c])));
var_dump(array_unique(['X','x','Y','y'], SORT_STRING | SORT_FLAG_CASE));

// Loose equality is non-transitive. PHP sorts before choosing survivors.
$mixed = range(1, 512);
$mixed[1] = '1';
$mixed[2] = true;
$mixed[3] = 1.0;
echo json_encode(array_keys(array_unique($mixed, SORT_REGULAR))), "\n";
foreach ([SORT_REGULAR, SORT_NUMERIC, SORT_STRING, SORT_STRING | SORT_FLAG_CASE] as $flags) {
    $result = array_unique([1, 2, 3, 9 => 1], $flags);
    $result[] = 4;
    echo json_encode($result), "\n";
}

// More than 16 elements exercises the order of the two sort partitions.
$letters = str_split('xAYbbXyaxYYYabAZy');
$objects = array_map(fn($s) => new StringKey($s, $s), $letters);
foreach ([SORT_STRING | SORT_FLAG_CASE, SORT_NATURAL] as $flags) {
    echo json_encode(array_keys(array_unique($objects, $flags))), "\n";
}
usort($letters, function ($a, $b) {
    echo $a, $b;
    return $a <=> $b;
});
echo "\n", implode('', $letters), "\n";
