<?php
declare(strict_types=1);

class NoFields {
    public function __construct() {}
}
class OneField {
    public function __construct(public int $id) {}
}
class TwoFields {
    public function __construct(public int $id, public string $text) {}
}
class ThreeFields {
    public function __construct(public int $id, public string $text, public bool $flag) {}
}
class FourFields {
    public function __construct(public $a, public $b, public $c, public $d) {}
}
class Permuted {
    public $a = 0, $b = 1, $c = 2, $d = 3;
    public function __construct($a, $b, $c, $d) {
        $this->d = $a;
        $this->b = $b;
        $this->a = $c;
        $this->c = $d;
    }
}
class RepeatWrite {
    public string $a = 'initial';
    public string $b = 'kept';
    public int $c;
    public function __construct(string $first, string $last, int $id) {
        $this->a = $first;
        $this->a = $last;
        $this->c = $id;
    }
}
class PartialTyped {
    public int $a, $b, $c;
    public function __construct(int $n) { $this->b = $n; }
}
class PartialUntyped {
    public $a, $b, $c;
    public function __construct($n) { $this->c = $n; }
}
class WideFields {
    public function __construct(public $a, public $b, public $c, public $d,
                                public $e, public $f, public $g, public $h) {}
}
class ArrayDefault {
    public $a, $b, $c, $d, $e, $f, $g, $h;
    public array $items = ['start'];
    public function __construct($n) { $this->h = $n; }
}

function buildFields($id, $first, $last) {
    return [
        new NoFields(),
        new OneField($id),
        new TwoFields($id, $last),
        new ThreeFields($id, $last, true),
        new FourFields($first, null, $id, 1.25),
        new Permuted($first, $id, false, $last),
        new RepeatWrite($first, $last, $id),
        new PartialTyped($id),
        new PartialUntyped($id),
        new WideFields($id, $first, $last, null, 1.5, false, $id, $last),
        new ArrayDefault($id),
    ];
}

function rootCounts($n, $text) {
    gc_collect_cycles();
    $start = gc_status()['roots'];
    $pair = new TwoFields($n, $text);
    $afterPair = gc_status()['roots'];
    $triple = new ThreeFields($n, $text, false);
    $afterTriple = gc_status()['roots'];
    return [$afterPair - $start, $afterTriple - $afterPair];
}

for ($i = 0; $i < 100; ++$i) {
    $fields = buildFields($i, "a$i", "b$i");
    $roots = rootCounts($i, "v$i");
}
foreach ($fields as $field) {
    echo get_class($field), ' ', json_encode(get_object_vars($field)), "\n";
}
var_dump($roots);
$fields[10]->items[] = 'changed';
var_dump((new ArrayDefault(0))->items);
try {
    buildFields(1, 42, 'last');
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
