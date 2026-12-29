<?php
declare(strict_types=1);

class RowReader {
    private int $start = 7;
    public function __construct(public array $rows) {}

    public function seed() {
        return $this->start;
    }
    public function scale($value) {
        return $this->seed() * $value;
    }
    public function pair($left, $right) {
        if ($right < 0) throw new DomainException(static::class);
        return [$left, $right, self::class, static::class];
    }
    public static function label($id) {
        return static::class . '/' . $id;
    }
    public function read($n) {
        $base = $this->seed();
        $scaled = $this->scale($n);
        $direct = $this->pair($base, $scaled);
        $nested = $this->pair(static::label($n + 1), $this->scale($n + 2));
        return [$direct, $nested, DerivedReader::label($n + $base)];
    }
}
class DerivedReader extends RowReader {
    private int $start = 30;
}

function rows($reader, $index) {
    $out = [];
    foreach ($reader->rows as $key => $row) {
        $out[$key] = $reader->scale($row['n']);
    }
    foreach ($reader->rows[$index]['parts'] as $pos => $value) {
        $out[] = [$pos, $value];
    }
    return $out;
}

function firstPair($items, &$previous) {
    foreach ($items as $key => $previous) {
        return [$key, $previous];
    }
    return null;
}

function headItem($items) {
    foreach ($items as $key => $value) {
        return [$key, $value];
    }
    return null;
}

class VirtualRows {
    public function __get($name) {
        echo "get $name\n";
        return ['r' => ['n' => 5, 'parts' => [4 => 2]]];
    }
    public function __call($name, $args) {
        echo "call $name\n";
        return -$args[0];
    }
}

$n = 3;
$parts = [10, &$n, 30];
unset($parts[0]);
$reader = new DerivedReader(['r' => ['n' => 2, 'parts' => $parts]]);
$iterator = new ArrayIterator(['first' => 6, 'second' => 9]);
$previous = null;
for ($i = 0; $i < 160; ++$i) {
    $result = $reader->read($i);
    $seen = rows($reader, 'r');
    $head = headItem($iterator);
    $pair = firstPair($iterator, $previous);
}
var_dump($result, $seen, $head, $pair, $previous);
var_dump(headItem(new ArrayIterator([])), headItem($parts));
$n = 11;
var_dump(rows($reader, 'r'), rows(new VirtualRows(), 'r'));
var_dump(firstPair([], $previous), $previous, firstPair($parts, $previous), $previous);
try {
    $reader->read(-1);
} catch (DomainException $e) {
    echo $e->getMessage(), ' ', $e->getTrace()[0]['function'], "\n";
}
var_dump($reader->read(2));
