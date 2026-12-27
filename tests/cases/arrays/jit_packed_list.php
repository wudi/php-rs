<?php
declare(strict_types=1);

class ListTarget {
    public int $left = 0;
    public ?int $middle = null;
    public bool $right = false;

    public function load(array $row): void {
        [$this->left, $this->middle, $this->right] = $row;
    }
}

class ListOverride extends ListTarget {
    public ?int $middle {
        set {
            echo "set after $this->left\n";
            $this->middle = $value + 1;
        }
    }
}

function selectParts(array $row) {
    [2 => $last, 0 => $first, 1 => $second] = $row;
    return [$first, $second, $last];
}

function unpackAliases(array $row, &$alias) {
    [$first, $alias, $last] = $row;
    return [$first, $alias, $last];
}

$t = new ListTarget;
for ($i = 0; $i < 150; ++$i) {
    $t->load([$i, null, true]);
    $result = selectParts([str_repeat('s', 8), [$i], $t]);
    $other = unpackAliases([$i, $i + 1, $i + 2], $alias);
}
var_dump($result[0], $result[1], $result[2] === $t, $alias, $other);
unset($result);
$t->load([1, 2, false]);
try {
    $t->load([3, 'bad', true]);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($t->left, $t->middle, $t->right);
set_error_handler(function ($level, $message) use ($t) {
    echo "$message after $t->left\n";
    throw new RuntimeException('missing');
});
$hole = [4, 5, true];
unset($hole[1]);
try {
    $t->load($hole);
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}
restore_error_handler();
$ref =& $t->left;
$t->load([6, &$ref, false]);
var_dump($ref, $t->middle);
$hook = new ListOverride;
$hook->load([7, 8, true]);
var_dump($hook->middle);
var_dump(selectParts([2 => 'a', 1 => 'b', 0 => 'c']));
$owner = new stdClass;
$owner->cycle = $owner;
$weak = WeakReference::create($owner);
$parts = selectParts([$owner, &$ref, 'end']);
unset($owner);
$ref = 42;
gc_collect_cycles();
var_dump($parts[1], $weak->get() === $parts[0]);
unset($parts);
gc_collect_cycles();
var_dump($weak->get());

class TypedList {
    public int $index = 0;
    public ?stdClass $item = null;
    public function load($row) {
        [$this->index, $this->item] = $row;
    }
}
$typed = new TypedList;
for ($i = 0; $i < 100; ++$i) {
    $typed->load([$i, null]);
}
try {
    $typed->load([100, new ListTarget]);
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($typed->index, $typed->item);
