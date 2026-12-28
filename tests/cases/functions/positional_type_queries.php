<?php
declare(strict_types=1);

interface Label {}
interface DerivedLabel extends Label {}
class Entry implements DerivedLabel {}
class ChildEntry extends Entry {}
class OtherEntry implements Label {}

function labelOf(Label $item): lAbEl { return $item; }
function parentOf(eNtRy $item): Entry { return $item; }
function accepts(Entry|ArrayObject $entry): string { return get_class($entry); }

$items = [new Entry, new ChildEntry, new OtherEntry];
for ($i = 0; $i < 90; ++$i) {
    $label = labelOf($items[$i % 3]);
    $entry = parentOf($items[$i % 2]);
}
var_dump(get_class($label), accepts($entry), accepts(new ArrayObject([])));
try {
    parentOf($label);
} catch (TypeError $e) {
    echo "wrong class\n";
}
$bag = new ArrayObject(['a' => 1]);
var_dump($bag->offsetExists('a'), $bag->offsetExists(key: 'b'));

// The first matching key can move between a reference and a plain string.
function lookup(string $needle, array $rows): array {
    return [in_array($needle, $rows, true), array_search($needle, $rows, true)];
}
$alias = "a\0b";
$rows = ['gone' => 'x', '00' => &$alias, 4 => "a\0b", 9 => 0];
unset($rows['gone']);
foreach (["a\0b", "a\0c", '0', 0] as $alias) {
    var_dump(lookup("a\0b", $rows), lookup('0', $rows));
}
$packed = array_fill(0, 100, 'abcdefgh');
$packed[] = "abcdefg\0";
var_dump(lookup("abcdefg\0", $packed), lookup('abcdefgi', $packed));
unset($packed[0], $packed[4]);
var_dump(lookup('abcdefgh', $packed));
