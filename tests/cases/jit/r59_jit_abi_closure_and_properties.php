<?php
declare(strict_types=1);

class SparseFields {
    public int $left;
    public int $middle;
    public int $right;

    function __construct(int $a, int $b) {
        $this->right = $a;
        $this->left = $b;
    }
}

class LooseFields {
    public $left, $middle, $right;

    function __construct($a, $b) {
        $this->right = $a;
        $this->right = $b;
    }
}

class MixedFields {
    public string $label = 'default';
    public int $id;
    public string $other = 'untouched';

    function __construct(int $id, string $label) {
        $this->id = $id;
        $this->label = $label;
    }
}

function fields($n, $text) {
    return [new SparseFields($n, $n + 1), new LooseFields($n, $text), new MixedFields($n, $text)];
}

function mapped($rows, $offset, $missing = false) {
    if ($missing) unset($offset);
    return array_map(static function ($n) use ($offset) {
        if ($n < 0) throw new DomainException('map');
        return $n + $offset;
    }, $rows);
}

function filtered($rows, $limit) {
    return array_filter($rows, static function ($n) use ($limit) {
        if ($n < 0) throw new DomainException('filter');
        return $n > $limit;
    });
}

for ($i = 0; $i < 180; ++$i) {
    $objects = fields($i, "v$i");
    $result = filtered(mapped([1, 2, 3], $i), $i + 1);
}
foreach ($objects as $object) var_dump(get_object_vars($object));
var_dump($result);
try {
    fields(2, 3);
} catch (TypeError $e) {
    echo $e->getTrace()[0]['class'], "\n";
}

foreach (['mapped', 'filtered'] as $fn) {
    try {
        $fn([2, -1, 3], 1);
    } catch (DomainException $e) {
        $trace = $e->getTrace();
        echo $e->getMessage(), ' ', $trace[1]['function'], ' ', $trace[2]['function'], "\n";
    }
}

set_error_handler(static function ($level, $message) {
    echo $message, "\n";
    var_dump(mapped([3], 4));
    return true;
});
var_dump(mapped([2], 5, true));
restore_error_handler();
var_dump(filtered(mapped([1, 2], 9), 10));
