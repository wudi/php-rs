<?php
declare(strict_types=1);

class Item {
    function __construct(public string $id) {}
    function name(): string { return $this->id; }
}
class TrackedItem extends Item {
    function __destruct() { echo "drop $this->id\n"; }
}
class Holder {
    public mixed $value = null;
    function put(mixed $value): static {
        $this->value = $value;
        return $this;
    }
}

class Rows implements IteratorAggregate {
    function __construct(public ArrayIterator $cursor) {}
    function getIterator(): Traversable { return $this->cursor; }
}

function names(Rows $rows, bool $skip): array {
    static $calls = 0;
    ++$calls;
    $names = [];
    foreach ($rows as $key => $item) {
        $name = $item->name();
        $names[$key] = $name;
        if ($skip && $key === 'first') $rows->cursor->next();
    }
    return $names;
}

function walk(Holder $holder, iterable $items): array {
    static $runs = 0;
    ++$runs;
    $out = [];
    foreach ($items as $key => $item) {
        $holder->put($item);
        $out[$key] = $item instanceof Item ? $item->name() : $item;
    }
    return $out;
}

function storeTwice(Holder $holder, $item): bool {
    $holder->put($item);
    return $holder->put($item) === $holder && $holder->value === $item;
}

$a = new Item('a');
$b = new Item('b');
$holder = new Holder;
$rows = ['first' => $a, 'again' => $a, 9 => $b, '09' => $a];
$it = new ArrayIterator($rows);
$aggregate = new Rows($it);
for ($i = 0; $i < 180; ++$i) {
    $plain = walk($holder, $rows);
    $spl = walk($holder, $it);
    $names = names($aggregate, false);
    $same = storeTwice($holder, $b);
}
var_dump($plain, $spl, $names, $it->valid(), $same);
var_dump(names($aggregate, true), $it->valid());

// Mixed tag changes, holes, and a reference bucket after the object run.
$source = $b;
$mixed = ['x' => $a, 1 => null, 2 => &$source, 3 => [1], 'n' => 3, 's' => 'text', 8 => $b];
unset($mixed[1]);
var_dump(walk($holder, $mixed), walk($holder, new ArrayIterator($mixed)));
$source = $a;
var_dump($holder->value === $b, walk($holder, []), $holder->value === $b);

// Self-copy must retain the property owner. Replacing the final owner
// runs the destructor before the next store, including through a reference.
var_dump(storeTwice($holder, new TrackedItem('one')));
echo "replace\n";
var_dump(storeTwice($holder, new TrackedItem('two')));
$alias =& $holder->value;
var_dump(storeTwice($holder, $a), $alias === $a);
