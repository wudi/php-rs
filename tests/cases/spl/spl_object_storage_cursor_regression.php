<?php
class CursorObject { function __construct(public string $id) {} }
$s = new SplObjectStorage;
$a = new CursorObject('a'); $b = new CursorObject('b'); $c = new CursorObject('c');
$s->attach($a, 'A'); $s->attach($b, 'B'); $s->attach($c, 'C');
$s->rewind(); $s->next(); $s->detach($b); $s->attach(new CursorObject('d'), 'D');
$out = [];
while ($s->valid()) { $out[] = [$s->key()->id, $s->getInfo()]; $s->next(); }
var_dump($out);
$s->rewind(); $s->removeAll($s); var_dump($s->count());
?>
