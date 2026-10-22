<?php
// SplObjectStorage: attach/contains/count/iteration/debug info.
$a = new stdClass();
$b = new stdClass();
$c = new stdClass();

$s = new SplObjectStorage();
$s->attach($a, 'A');
$s[$b] = 'B';
$s->offsetSet($c);

var_dump(count($s), $s->count());
var_dump($s->contains($a), $s->offsetExists($b), isset($s[$c]));
var_dump($s->offsetGet($a), $s->offsetGet($c));

// attaching again keeps position, replaces info
$s->attach($a, 'A2');
var_dump($s->offsetGet($a));

foreach ($s as $k => $obj) {
    echo $k, ' => ', $s->getInfo(), "\n";
}

$s->rewind();
var_dump($s->key(), $s->valid());
$s->next();
var_dump($s->key(), $s->current() === $b);
$s->seek(2);
var_dump($s->key(), $s->current() === $c);
try {
    $s->seek(3);
} catch (OutOfBoundsException $e) {
    echo $e->getMessage(), "\n";
}
try {
    $s->offsetGet(new stdClass());
} catch (UnexpectedValueException $e) {
    echo $e->getMessage(), "\n";
}

$s->detach($b);
var_dump(count($s), $s->contains($b));
unset($s[$a]);
var_dump(count($s));

$s->rewind();
$s->next();
try {
    $s->current();
} catch (RuntimeException $e) {
    echo $e->getMessage(), "\n";
}

var_dump($s->getHash($a) === $s->getHash($a));

$t = new SplObjectStorage();
$t->attach($a, 1);
$t->attach($b, 2);
$u = new SplObjectStorage();
$u->attach($b, 9);
$u->attach($c, 3);
var_dump($t->addAll($u), count($t));
var_dump($t->offsetGet($b));
var_dump($t->removeAll($u), count($t));
$t->removeAllExcept($u);
var_dump(count($t));

// clone copies the elements, not the cursor
$t = new SplObjectStorage();
$t[$a] = 1;
$t[$b] = 2;
$v = clone $t;
var_dump(count($v), $v[$a], $v[$b]);
$t->detach($a);
var_dump(count($t), count($v));
