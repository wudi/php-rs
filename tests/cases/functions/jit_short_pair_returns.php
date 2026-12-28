<?php
declare(strict_types=1);

class PairMapper {
    public int $calls = 0;

    function offset(): int { return $this->calls; }

    function add(int $value, int $offset): int {
        static $seen = 0;
        ++$seen;
        ++$this->calls;
        if ($value < 0) throw new DomainException("negative at $seen");
        return $value + $offset;
    }

    function map(array $row): array {
        $offset = $this->offset();
        return array_map(fn($n) => $this->add($n, $offset), $row);
    }
}

function mapPairs(PairMapper $mapper, iterable $input): array {
    $result = [];
    foreach ($input as $key => $value) {
        $result[$key] = $mapper->map([$key => $value]);
    }
    return $result;
}

$mapper = new PairMapper;
$n = 4;
$input = ['a' => 1, 2 => 2, '02' => &$n, 7 => 3];
unset($input[2]);
for ($i = 0; $i < 200; ++$i) {
    $n = $i;
    $plain = mapPairs($mapper, $input);
    $spl = mapPairs($mapper, new ArrayIterator($input));
}
var_dump($plain, $spl, $mapper->calls);

foreach ([-1, 'bad', 8] as $n) {
    $it = new ArrayIterator($input);
    try {
        var_dump(mapPairs($mapper, $it));
    } catch (DomainException | TypeError $e) {
        var_dump($e::class, $it->key(), $mapper->calls);
    }
}
var_dump(mapPairs($mapper, [9, 10]), $mapper->calls);

// A warmed two-argument call can throw before or after entering the body.
function directPair(PairMapper $mapper, $value) {
    return $mapper->add($value, 10);
}
for ($i = 0; $i < 150; ++$i) {
    $last = directPair($mapper, $i);
}
var_dump($last);
foreach (['invalid', -1, 3] as $value) {
    try {
        var_dump(directPair($mapper, $value));
    } catch (TypeError | DomainException $e) {
        var_dump($e::class, $mapper->calls);
    }
}
