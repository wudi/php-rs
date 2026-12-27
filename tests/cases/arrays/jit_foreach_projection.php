<?php
declare(strict_types=1);

function projectRows(iterable $rows, bool $stop = false): array {
    $out = [];
    foreach ($rows as $key => [, $name, $number]) {
        $out[$key] = [$name, $number];
        if ($stop) break;
    }
    return $out;
}

function updateRows(array $rows, &$target): void {
    foreach ($rows as [$target, $other]) {
        $target += $other;
    }
}

function nestedRows(array $groups): int {
    $sum = 0;
    foreach ($groups as $rows) {
        foreach ($rows as $value) {
            if ($value < 0) break;
            $sum += $value;
        }
    }
    return $sum;
}

$rows = [['x', str_repeat('a', 8), 1], 'k' => ['x', 'b', 2], ['x', 'c', 3]];
$target = 0;
for ($i = 0; $i < 200; ++$i) {
    $out = projectRows($rows);
    updateRows([[1, 2], [3, 4]], $target);
    $total = nestedRows([[], [1, 2], [3, -1, 4], [], [5]]);
}
var_dump($out, $target, $total, projectRows([]), projectRows($rows, true));
$alias = 'old';
$rows['k'][1] =& $alias;
$copy = projectRows($rows);
$alias = 'new';
var_dump($copy['k'], projectRows(new ArrayIterator($rows))['k']);
$rows['k'] = [2 => 42, 1 => 'hash'];
var_dump(projectRows($rows)['k']);

set_error_handler(static function ($level, $message) {
    throw new ErrorException($message);
});
try {
    projectRows([['x', 'ok', 1], ['x', 'short'], ['x', 'unreachable', 3]]);
} catch (ErrorException $e) {
    echo $e->getMessage(), "\n";
}
try {
    updateRows([[1, 2], [42]], $target);
} catch (ErrorException $e) {
    echo $e->getMessage(), " after ", $target, "\n";
}
restore_error_handler();

$owner = new stdClass;
$weak = WeakReference::create($owner);
$input = [[0, 'start', 1], [0, $owner, 2], [0, 'end', 3]];
$copy = projectRows($input);
unset($owner, $input);
var_dump($weak->get() === $copy[1][0]);
unset($copy);
gc_collect_cycles();
var_dump($weak->get());

function reorderRows(array $rows): array {
    $result = [];
    foreach ($rows as [4 => $four, 0 => $zero, 4 => $again]) {
        $result[] = [$four, $zero, $again];
    }
    return $result;
}

$values = [[0 => 'one', 4 => 'two'], [4 => 'three', 0 => 'four']];
for ($i = 0; $i < 100; $i++) $result = reorderRows($values);
var_dump($result);
