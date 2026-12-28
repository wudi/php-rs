<?php
declare(strict_types=1);

class QueryTable {
    public array $values = ['nil' => null, 7 => 'seven', '07' => 'leading'];

    function contains(string $k): bool {
        return array_key_exists($k, $this->values);
    }

    function present(string $k): bool {
        return isset($this->values[$k]);
    }

    function read(string $k, mixed $default = null): mixed {
        return array_key_exists($k, $this->values) ? $this->values[$k] : $default;
    }

    function fromOther($other, $k) {
        if (isset($other->values[$k])) {
            $k = $this->values[$k];
        }
        return $k;
    }
}

class ObservedTable extends QueryTable {
    public array $values {
        get {
            echo "read hook\n";
            return ['nil' => 'changed'];
        }
    }
}

class TemporaryTable extends QueryTable {
    function __destruct() { echo "retired\n"; }
}

function query($box, $key, $default) {
    return [
        $box->table->contains($key),
        $box->table->present($key),
        $box->table->read($key, $default),
        $box->table->read($key),
    ];
}

function firstValue($items) {
    if (null === $items[0]) return 'none';
    return $items[0];
}

$table = new QueryTable;
$other = clone $table;
$box = (object)['table' => $table];
for ($i = 0; $i < 250; ++$i) {
    $a = query($box, 'nil', 'default');
    $b = firstValue(['packed']);
    $c = $table->fromOther($other, '7');
}
var_dump($a, $b, $c);
foreach (['7', '07', 'missing'] as $key) {
    var_dump(query($box, $key, 'default'));
}
$other->values[7] = 'different';
var_dump($table->fromOther($other, '7'));
unset($other->values[7]);
var_dump($table->fromOther($other, '7'));

$table->values[7] =& $alias;
$alias = 'before';
$copy = query($box, '7', null);
$alias = 'after';
var_dump($copy, query($box, '7', new stdClass)[2]);
try {
    query($box, 7, null);
} catch (TypeError $e) {
    echo "key type\n";
}
$box->table = new ObservedTable;
var_dump(query($box, 'nil', 'default'));
$box->table = new TemporaryTable;
var_dump(query($box, 'missing', 'default'));
unset($box->table);

var_dump(firstValue([null]), firstValue([false]), firstValue("bytes"), firstValue([&$alias]));
set_error_handler(function ($level, $message) {
    echo $message, "\n";
    throw new RuntimeException('stop');
});
try {
    firstValue([]);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
restore_error_handler();

class Reads implements ArrayAccess {
    private int $count = 0;
    function offsetGet(mixed $key): mixed { return ++$this->count; }
    function offsetExists(mixed $key): bool { return true; }
    function offsetSet(mixed $key, mixed $value): void {}
    function offsetUnset(mixed $key): void {}
}
var_dump(firstValue(new Reads));

function suspendedQueries($box) {
    yield query($box, '7', 'missing')[2];
    yield query($box, '7', 'missing')[2];
}

$box->table = $table;
$fiber = new Fiber(function () use ($box) {
    foreach (suspendedQueries($box) as $value) {
        Fiber::suspend($value);
    }
});
var_dump($fiber->start());
$alias = 'resumed';
var_dump($fiber->resume());
$fiber->resume();
