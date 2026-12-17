<?php
namespace KeyQueries;

use function array_key_exists as has;

function probes($row, $key) {
    $direct = has($key, $row);
    $negated = !has($key, $row);
    $both = is_array($row) && has($key, $row);
    $either = !is_array($row) || has($key, $row);
    $choice = has($key, $row) ? 'present' : 'missing';
    $effects = 0;
    if (has($key, $row) && ++$effects) ++$effects;
    if (has($key, $row) || ++$effects) ++$effects;
    var_dump([$direct, $negated, $both, $either, $choice, $effects]);
}

$row = [0 => null, 1 => false, -1 => 'x', '01' => 4, "a\0b" => null];
foreach ([0, '0', false, true, -1, '01', '1', '00', "a\0b", 'no'] as $key) {
    probes($row, $key);
}
// The key, the subject and the result may refer to the same local.
$key = '01';
$other =& $key;
$key = has($key, $row);
var_dump($other, has($other, $row));
$copy = $row;
$copy = has('01', $copy);
var_dump($copy, has('01', $row));

function transitions() {
    $row = ['x' => null];
    $key = 'x';
    set_error_handler(function ($level, $message) use (&$row) {
        echo $level, ' ', $message, "\n";
        $row[''] = 1;
        return true;
    });
    try {
        for ($i = 0; $i < 300; ++$i) {
            if ($i === 100) unset($key);
            if ($i === 101) $key = [];
            if ($i === 102) $key = 'x';
            if ($i === 200) $row = null;
            if ($i === 201) $row = ['x' => false];
            try {
                $present = has($key, $row) && has('x', $row);
                if ($i % 100 < 3) var_dump($present);
            } catch (\TypeError $e) {
                echo $e->getLine(), ' ', $e->getMessage(), "\n";
            }
        }
    } finally {
        restore_error_handler();
    }
}
transitions();

// A reference key and subject can change between visits to one backedge.
function repeated(&$row, &$key) {
    $i = 0;
    do {
        if (++$i === 3) $key = 'no';
    } while (has($key, $row));
    echo $i, ' ', $key, "\n";
}
$key = '01';
repeated($row, $key);
function aliases(&$row, &$key) {
    set_error_handler(function ($level, $message) use (&$row, &$key) {
        echo $level, ' ', $message, "\n";
        $row = ['new' => 1];
        $key = 'new';
        throw new \RuntimeException('swapped');
    });
    try {
        foreach (['01', null, 'new', 1.25, [], 'new'] as $key) {
            try {
                var_dump(has($key, $row));
            } catch (\Throwable $e) {
                echo $e::class, ' ', $e->getMessage(), "\n";
            }
        }
    } finally {
        restore_error_handler();
    }
}
$mutable = ['01' => 1];
aliases($mutable, $key);
var_dump($mutable, $key);
var_dump(has('no', $row) && has($undefined, $row));
var_dump(has('01', $row) || has($undefined, $row));
var_dump(array_key_exists('no', $row), has(...['01', $row]));
function array_key_exists($key, $row) { return 'local'; }
