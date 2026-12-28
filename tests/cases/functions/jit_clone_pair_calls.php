<?php
declare(strict_types=1);

class Row {
    public int $number = 1;
    public array $parts = ['original'];
    public ?Row $peer = null;

    public function label($key, $suffix) {
        static $calls = 0;
        ++$calls;
        if ($suffix === 'fail') throw new RuntimeException(static::class . "/$key");
        return [self::class, static::class, $key, $this->parts, $suffix];
    }
}
class InheritedRow extends Row {}
class OtherRow extends Row {
    public function label($key, $suffix) {
        return parent::label($key, strtoupper($suffix));
    }
}

// Keep a real caller frame and exercise the same two-argument call site
// with different called scopes and a fresh clone on each iteration.
function copies(iterable $rows, string $suffix): array {
    static $calls = 0;
    ++$calls;
    $result = [];
    foreach ($rows as $key => $row) {
        $copy = clone $row;
        $copy->parts[] = $key;
        $result[] = $copy->label($key, $suffix);
    }
    return $result;
}

$first = new InheritedRow;
$rows = ['01' => &$first, 9 => new OtherRow, -2 => new Row];
$cursor = new ArrayIterator($rows);
for ($i = 0; $i < 160; ++$i) {
    $result = copies($i % 2 ? $cursor : $rows, 'ok');
}
var_dump($result, $first->parts, $cursor->valid());
try {
    copies($cursor, 'fail');
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
    unset($e);
}
var_dump($cursor->key(), copies($cursor, 'again') === copies($rows, 'again'));

// A retained typed alias must still constrain writes after the original
// property is unset. A sole reference separates when copied.
function duplicateRow($row) { return clone $row; }
for ($i = 0; $i < 160; ++$i) $copy = duplicateRow($first);
$alias =& $first->number;
$sole =& $first->parts;
unset($sole);
$copy = duplicateRow($first);
$copy->parts[] = 'local';
$copy->number = 7;
var_dump($first->parts, $copy->parts, $alias);
unset($first->number);
try {
    $alias = [];
} catch (TypeError $e) {
    echo "typed\n";
    unset($e);
}
unset($copy->number);
$alias = 'free';
var_dump($alias);

$first->peer = $first;
$weak = WeakReference::create($first);
$copy = duplicateRow($first);
unset($first, $cursor, $rows);
gc_collect_cycles();
var_dump($copy->peer === $weak->get());
unset($copy);
gc_collect_cycles();
var_dump($weak->get());
