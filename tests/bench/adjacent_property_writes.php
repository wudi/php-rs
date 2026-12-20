<?php
// iters: 300000
// Keep eight writes per iteration. The alternate mode changes the receiver
// after each assignment to measure the cost of rejecting a run.
class WriteFields {
    public int $a = 0, $b = 0, $c = 0, $d = 0;
    public ?int $e = 0, $f = 0, $g = 0, $h = 0;
}
$first = new WriteFields;
$second = new WriteFields;
$alternate = ($argv[1] ?? '') === 'alternate';
$n = 300000;
$start = hrtime(true);
if ($alternate) {
    for ($i = 0; $i < $n; ++$i) {
        $first->a = $i;
        $second->b = 1;
        $first->c = $i;
        $second->d = 2;
        $first->e = null;
        $second->f = $i;
        $first->g = null;
        $second->h = $i;
    }
} else {
    for ($i = 0; $i < $n; ++$i) {
        $first->a = $i;
        $first->b = 1;
        $first->c = $i;
        $first->d = 2;
        $first->e = null;
        $first->f = $i;
        $first->g = null;
        $first->h = $i;
    }
}
$elapsed = hrtime(true) - $start;
$last = $n - 1;
$odd = $alternate ? $second : $first;
if ([$first->a, $odd->b, $first->c, $odd->d, $first->e, $odd->f, $first->g, $odd->h]
    !== [$last, 1, $last, 2, null, $last, null, $last]
    || ($alternate && ($first->b !== 0 || $second->a !== 0))) {
    throw new LogicException('Unexpected property values');
}
echo $elapsed / $n, "\n";
