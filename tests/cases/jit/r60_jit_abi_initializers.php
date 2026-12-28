<?php
declare(strict_types=1);

class SingleField {
    public function __construct(public string $name) {}
}

class PairFields {
    public string $first = 'kept';
    public string $last;

    public function __construct(string $a, string $b) {
        $this->last = $a;
        $this->last = $b;
    }
}

class ReversedFields {
    public $a, $b;

    public function __construct($first, $last) {
        $this->b = $first;
        $this->a = $last;
    }
}

class EventFields {
    public bool $stopped = false;
    public function __construct(public string $name, public int $id) {}
}

class WideFields {
    public $a, $b, $c, $d, $e, $f, $g, $h;
    public $i, $j, $k, $l, $m, $n, $o, $p;

    public function __construct($a, $b, $c, $d, $e, $f, $g, $h) {
        $this->o = $a;
        $this->b = $b;
        $this->k = $c;
        $this->d = $d;
        $this->e = $e;
        $this->i = $f;
        $this->a = $g;
        $this->p = $h;
    }
}

function fields($first, $last, $n) {
    return [
        new SingleField($last),
        new PairFields($first, $last),
        new ReversedFields($first, $last),
        new EventFields($last, $n),
        new WideFields($first, $last, 1, false, null, 2.5, $n, $last),
    ];
}

class Mapper {
    public function __construct(private int $offset) {}

    public function run($values, $label) {
        return array_map(function ($n) use ($label) {
            return [static::class, $label, $this->offset + $n];
        }, $values);
    }
}

class ChildMapper extends Mapper {}

$mapper = new ChildMapper(3);
for ($i = 0; $i < 150; ++$i) {
    $objects = fields("first$i", "last$i", $i);
    $result = $mapper->run([$i], "row$i");
}
foreach ($objects as $obj) var_dump(get_object_vars($obj));
var_dump($result);

// Even an overwritten parameter must pass its declaration's type check.
try {
    fields(42, 'last', 1);
} catch (TypeError $e) {
    echo $e->getTrace()[0]['class'], "\n";
}

// A type error in the builtin must leave the next closure call usable.
try {
    $mapper->run(null, 'bad');
} catch (TypeError $e) {
    echo $e->getTrace()[0]['function'], "\n";
}
var_dump($mapper->run([10], 'after'));
