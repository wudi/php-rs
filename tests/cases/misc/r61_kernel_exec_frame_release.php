<?php
function joinValues($left, $right) {
    return $left . $right;
}

function stringFrame($text, $number) {
    $literal = 'constant';
    $copy = $text;
    $local = str_repeat($text, 3);
    $alias = $local;
    return joinValues($copy, $number) . strlen($alias) . $literal;
}

class FrameObserver {
    public ?self $link = null;
    public function __construct(private string $name, private bool $fail = false) {}

    public function __destruct() {
        echo "drop ", $this->name, "\n";
        if ($this->name === 'first') {
            echo stringFrame(str_repeat('r', 3), 7), "\n";
        }
        if ($this->fail) {
            throw new RuntimeException($this->name);
        }
    }
}

function mixedFrame($text, $array, &$result, $bodyThrows, $dropThrows) {
    $number = 17;
    $literal = 'literal';
    $shared = $text;
    $sole = str_repeat($shared, 5);
    $another = $array;
    $first = new FrameObserver('first');
    $alias =& $result;
    $alias = joinValues($array[0], $number);
    $second = new FrameObserver('second', $dropThrows);
    $nested = [new FrameObserver('nested')];
    $last = new FrameObserver('last');
    if ($bodyThrows) {
        throw new LogicException('body');
    }
    return $sole;
}

$text = str_repeat('ab', 4);
$array = [$text];
foreach ([[false, false], [false, true], [true, false], [true, true]] as [$bodyThrows, $dropThrows]) {
    try {
        echo mixedFrame($text, $array, $result, $bodyThrows, $dropThrows), "\n";
    } catch (Throwable $e) {
        echo "caught ", $e->getMessage(), " ", $result, "\n";
        if ($e->getPrevious()) {
            echo "previous ", $e->getPrevious()->getMessage(), "\n";
        }
    }
}
var_dump($text, $array);

function cycleFrame($text) {
    $temporary = str_repeat($text, 2);
    $object = new FrameObserver('cycle');
    $object->link = $object;
    $alias =& $object;
    return WeakReference::create($alias);
}

$weak = cycleFrame($text);
var_dump($weak->get() !== null);
gc_collect_cycles();
var_dump($weak->get() === null);

function dropTable($text) {
    $table = ['fixed' => 1, 'x' => null, '' => false];
    $shared = [];
    for ($i = 0; $i < 1024; ++$i) {
        $key = $text . $i;
        $shared[] = $key;
        $table[$key] = $i;
        $table['only-' . $i] = true;
        $table[$i] = $i;
    }
    unset($key);
    for ($i = 1; $i < 1024; $i += 4) {
        unset($table[$shared[$i]], $table[$i]);
    }
    $table[str_repeat('L', 20000)] = null;
    $before = memory_get_usage();
    $count = count($table);
    unset($table);
    $after = memory_get_usage();
    return [$count, $shared[0], $shared[1023], $after < $before];
}

var_dump(dropTable($text));
memory_reset_peak_usage();
$before = memory_get_usage();
for ($i = 0; $i < 8; ++$i) {
    dropTable($text);
    stringFrame($text, $i);
}
var_dump(memory_get_usage() - $before, memory_get_peak_usage() > $before);

foreach (['', 'a', "éλ", "\xFF\0b", 0, -31, PHP_INT_MIN, PHP_INT_MAX] as $left) {
    foreach (['', "Ω", "\0\x80", 7, -42] as $right) {
        echo bin2hex(joinValues($left, $right)), "\n";
    }
}

function appendParts($value, $suffix) {
    $alias = $value;
    $chain = ($value . '') . $alias . $suffix . strrev($suffix);
    return [$value, $alias, bin2hex($chain)];
}

var_dump(appendParts($text, "Ω"), appendParts('', 'end'));
