<?php
// Corruption / write-lock handling: a comparator that throws leaves the heap
// corrupted until recoverFromCorruption(), and re-entrant writes are refused.
class BadHeap extends SplMaxHeap
{
    public $fail = false;

    public function compare(mixed $a, mixed $b): int
    {
        if ($this->fail) {
            throw new Exception("boom");
        }
        return $a <=> $b;
    }
}

$b = new BadHeap();
$b->insert(1);
$b->fail = true;
try {
    $b->insert(2);
} catch (Exception $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
var_dump($b->isCorrupted());
foreach (['top', 'extract', 'insert'] as $op) {
    try {
        $op === 'insert' ? $b->insert(3) : $b->$op();
    } catch (RuntimeException $e) {
        echo $e->getMessage(), "\n";
    }
}
var_dump($b->recoverFromCorruption(), $b->isCorrupted());

// insert() from inside compare(): the write lock rejects the nested write
class ReenterHeap extends SplMaxHeap
{
    public $armed = false;

    public function compare(mixed $a, mixed $b): int
    {
        if ($this->armed) {
            $this->armed = false;
            try {
                $this->insert(99);
            } catch (RuntimeException $e) {
                echo "nested: ", $e->getMessage(), "\n";
            }
        }
        return $a <=> $b;
    }
}
$r = new ReenterHeap();
$r->insert(1);
$r->armed = true;
$r->insert(5);
echo count($r), "\n";

// foreach by reference is refused
$h = new SplMaxHeap();
$h->insert(1);
try {
    foreach ($h as &$v) {
        $v = 0;
    }
} catch (Error $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}

// __debugInfo reports the private flags/isCorrupted/heap slots
$d = new SplMaxHeap();
$d->insert(4);
$d->insert(9);
var_dump($d);

$q = new SplPriorityQueue();
$q->insert('a', 2);
var_dump($q);

// a subclass still reports the base class's private slot names
class SubPQ extends SplPriorityQueue
{
}
$s = new SubPQ();
$s->insert('b', 1);
var_dump($s);

// __unserialize rejects malformed state
foreach ([
    [[], ['flags' => 0]],
    [[], ['flags' => 0, 'heap_elements' => [['data' => 1]]]],
] as $data) {
    try {
        (new SplPriorityQueue())->__unserialize($data);
    } catch (Exception $e) {
        echo get_class($e), ": ", $e->getMessage(), "\n";
    }
}
try {
    (new SplMaxHeap())->__unserialize([[], ['flags' => 5, 'heap_elements' => []]]);
} catch (Exception $e) {
    echo get_class($e), ": ", $e->getMessage(), "\n";
}
