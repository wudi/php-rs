<?php
declare(strict_types=1);

class OffsetTable {
    public array $items = [];
    public function read($key) {
        return $this->items[$key] ?? otherwiseValue($key);
    }
    public function argument($key, $default) {
        return decorate($this->items[$key] ?? $default);
    }
}
class HookTable extends OffsetTable {
    public int $reads = 0;
    public array $items {
        get {
            ++$this->reads;
            return ['x' => 'hook'];
        }
    }
}
#[AllowDynamicProperties]
class Bag {}
function decorate($value) { return [$value]; }
function otherwiseValue($key) {
    global $fallbacks;
    ++$fallbacks;
    if ($key === 'throw') {
        throw new RuntimeException('fallback');
    }
    return 'missing';
}
function externalRead($table, $key) {
    return $table->items[$key] ?? otherwiseValue($key);
}
function localRead($array, $key) {
    return $array[$key] ?? otherwiseValue($key);
}
function fill(array $array, $key) {
    $array[$key] ??= otherwiseValue($key);
    return $array;
}

$fallbacks = 0;
$table = new OffsetTable;
$table->items = [7, 8, 9];
unset($table->items[1]);
for ($i = 0; $i < 100; ++$i) {
    $key = $i % 3;
    $a = localRead($table->items, $key);
    $b = externalRead($table, $key);
    $c = $table->read($key);
    $filled = fill($table->items, $key);
    if ($a !== $b || $a !== $c || $table->argument($key, 'missing') !== [$a]
        || $filled[$key] !== $a || array_key_exists(1, $table->items)) {
        echo "mismatch $i\n";
    }
}
$ref = 'referenced';
$table->items = [2 => 'two', '02' => 'zero-two', 'x' => &$ref, 'n' => null, 'z' => 0, 'f' => false];
$copy = $table->items;
foreach (['2', '02', 'x', 'n', 'z', 'f', 8] as $key) {
    var_dump(localRead($copy, $key), externalRead($table, $key), $table->argument($key, 'default'));
}
$table->items[''] = 'empty';
set_error_handler(function ($severity, $message) {
    echo $severity, ' ', $message, "\n";
    return true;
});
var_dump($table->argument(null, 'default'), localRead([], null));
restore_error_handler();
set_error_handler(function () {
    throw new RuntimeException('offset handler');
});
try {
    $table->argument(null, 'unused');
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
restore_error_handler();
$ref = null;
var_dump(fill($copy, 'x')['x'], $ref, fill($copy, 'n')['n'], $copy['n']);
$hook = new HookTable;
$bag = new Bag;
$bag->items = ['x' => 'dynamic'];
var_dump($hook->read('x'), externalRead($hook, 'x'), $hook->reads, externalRead($bag, 'x'));
var_dump(localRead('abc', -1), localRead(null, 3));
try {
    $table->read('throw');
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
var_dump($fallbacks);
