<?php
class RowSequence implements IteratorAggregate {
    public function __construct(private array $rows) {}
    public function getIterator(): Traversable {
        return new ArrayIterator($this->rows);
    }
}

foreach ([[], ['first' => (object)['n' => 1], 7 => (object)['n' => 2],
               '07' => (object)['n' => 3], -4 => (object)['n' => 4]]] as $rows) {
    foreach ([new ArrayIterator($rows), new ArrayObject($rows), new RowSequence($rows)] as $seq) {
        $seen = [];
        foreach ($seq as $key => $row) {
            $seen[$key] = [$row->n, $row === $rows[$key]];
        }
        foreach ($seq as $row) $seen[] = $row->n;
        var_dump($seen);
    }
}

// A cloned iterator and an ArrayObject view share storage but have separate cursors.
foreach ([ArrayIterator::class, ArrayObject::class] as $class) {
    $later = 'old';
    $source = ['a' => 'first', 2 => 'delete', 'b' => &$later, 8 => null];
    $owner = new $class($source);
    $it = $owner instanceof ArrayObject ? $owner->getIterator() : $owner;
    $view = clone $it;
    $view->rewind();
    foreach ($it as $key => $value) {
        if ($key === 'a') {
            unset($owner[2]);
            $later = 'updated';
            $owner[] = 'appended';
            $view->next();
        }
        var_dump($key, $value, $it->valid(), $it->key(), $it->current(), $view->key());
    }
    var_dump($it->valid(), $it->key(), $it->current());
    $it->rewind();
    $it->next();
    var_dump($it->key(), $it->current());
    foreach ($owner as $key => &$value) {
        if ($key === 'b') $value = 'via alias';
    }
    unset($value);
    var_dump($source, $later, $owner->getArrayCopy());
}

// A registered position must follow the owner's replacement table.
$owner = new ArrayObject(['a' => 1, 'b' => 2]);
$it = $owner->getIterator();
$it->rewind();
$it->next();
$owner->exchangeArray(['x' => 3, 'y' => 4]);
var_dump($it->valid(), $it->key(), $it->current());
foreach ($it as $key => $value) var_dump($key, $value, $it->key());

// The first non-scalar argument resumes ordinary calls at that exact bucket.
class StringRow {
    public function __construct(private mixed &$later) {}
    public function __toString(): string {
        echo "converted\n";
        $this->later = 'AFTER';
        return 'MIDDLE';
    }
}
$later = 'BEFORE';
$dynamic = str_repeat("Ab\0", 4);
$mixed = [$dynamic => 'START', 17 => 'NEXT', 'Ab' => new StringRow($later),
          -3 => &$later, 'ab' => 'END'];
next($mixed);
$lower = array_map('strtolower', $mixed);
$lower[] = 'tail';
var_dump(key($mixed), key($lower), $lower);
var_dump(array_map('strlen', $lower), array_map(static fn($v) => "[$v]", $lower));
try {
    array_map('strlen', ['a' => 'ok', 5 => [], 'b' => 'unreachable']);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}

$sparse = [0 => 'zero', 3 => &$later, 6 => 'six'];
unset($sparse[0]);
$out = array_map(static fn($v) => strtolower($v), $sparse);
$out[] = 'tail';
var_dump($out, array_map('strlen', $sparse), array_map(null, $sparse));
$names = ['First' => 'old', 'FIRST' => &$later, '07' => 'digits', 7 => 'int',
          $dynamic => 'binary', 'Last' => 'end'];
foreach ([CASE_LOWER, CASE_UPPER] as $mode) {
    $folded = array_change_key_case($names, $mode);
    $merged = array_merge($folded, $sparse, ['07' => 'new'], [-8 => 'last']);
    $merged[array_key_first($merged)] = 'changed';
    var_dump(array_keys($merged), array_values($merged), $later);
}

$middle = [10 => 'ten', 'k' => 'second'];
$parts = [['k' => 'first'], &$middle, ['tail']];
var_dump(array_merge(...$parts), array_merge($middle), array_merge());
