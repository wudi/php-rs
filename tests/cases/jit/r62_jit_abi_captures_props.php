<?php
declare(strict_types=1);

class Triple {
    public function __construct(public int $n, public string $name, public bool $ok) {}
}
class Quad {
    public function __construct(public $a, public $b, public $c, public $d) {}
}
class Partial {
    public $x = 'keep', $y = 17, $z = true, $w = 0.25;
    public function __construct($a, $b, $c) {
        $this->w = $a;
        $this->x = $b;
        $this->w = $c;
    }
}

function makeValues($n, $name, $v) {
    $triple = new Triple($n, $name, false);
    $quad = new Quad($name, $v, $n, 2.5);
    $partial = new Partial($n, $name, $v);
    return [(array) $triple, (array) $quad, (array) $partial];
}

function retainCallback($cb, $ignored) {
    return $cb;
}

class Mapper {
    private int $base = 2;
    public function callbacks($rows, $offset) {
        $plain = array_map(static fn($n) => $n * 2, $rows);
        $one = array_map(fn($n) => $this->base + $offset + $n, $rows);
        $two = array_filter($one, static function ($n) use ($offset, $plain) {
            return $n > $offset + $plain[0];
        });
        $saved = retainCallback(fn() => [static::class, $offset], ++$offset);
        return [$plain, $one, $two, $saved];
    }
}
class ChildMapper extends Mapper {}

function captured($value, $unset) {
    if ($unset) unset($value);
    return array_map(static function ($n) use ($value) {
        return [$value, $n];
    }, [1]);
}

$mapper = new ChildMapper();
for ($i = 0; $i < 160; ++$i) {
    $values = makeValues($i, "row-$i", null);
    [$a, $b, $c, $saved] = $mapper->callbacks([2, 3], $i);
    if ($i === 32) $early = $saved;
    captured($i, false);
}
var_dump($values, $a, $b, $c, $early(), $saved());
$x = 8;
$alias =& $x;
$fromRef = makeValues(2, 'end', $alias);
$x = 9;
var_dump($fromRef, makeValues(3, 'array', [$x]));
try {
    makeValues(4, 123, false);
} catch (TypeError $e) {
    echo $e->getTrace()[0]['function'], "\n";
}
set_error_handler(static function ($level, $message) {
    echo $message, "\n";
    var_dump(captured('inner', false));
    return true;
});
var_dump(captured('outer', true));
restore_error_handler();
