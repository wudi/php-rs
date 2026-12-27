<?php
declare(strict_types=1);

class Source {
    public function __construct(public int $value) {}
    public function get(): int { return $this->value; }
}

function twice(int $n): int { return $n + $n; }

// Force real frames with enough live locals to exhaust the contiguous
// segment. Check the same leaf and nested calls during the unwind.
$locals = '';
for ($i = 0; $i < 400; ++$i) {
    $locals .= '$local' . $i . ' = $depth;';
}
eval('function descend(Source $source, int $depth): int {
    ' . $locals . '
    $before = $source->get();
    $sum = $depth ? descend($source, $depth - 1) : 0;
    return $sum + $local399 + $before + twice($source->get());
}');

$source = new Source(3);
for ($i = 0; $i < 50; ++$i) descend($source, 3);
var_dump(descend($source, 55));
$source->value = -4;
var_dump(descend($source, 1), descend($source, 48));
