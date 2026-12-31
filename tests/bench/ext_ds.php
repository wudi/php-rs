<?php
// Hot-path timings for Ds collections.

function bench(string $label, callable $fn): void
{
    $start = hrtime(true);
    $fn();
    $ms = (hrtime(true) - $start) / 1e6;
    printf("%s %.3f ms\n", $label, $ms);
}

bench("seq push 100k", function () {
    $seq = new Ds\Seq();
    for ($i = 0; $i < 100000; $i++) {
        $seq->push($i);
    }
});

bench("seq get 100k", function () {
    $seq = new Ds\Seq();
    for ($i = 0; $i < 100000; $i++) {
        $seq->push($i);
    }
    $sum = 0;
    for ($i = 0; $i < 100000; $i++) {
        $sum += $seq[$i];
    }
});

bench("map put/get 50k", function () {
    $map = new Ds\Map();
    for ($i = 0; $i < 50000; $i++) {
        $map[$i] = $i;
    }
    $sum = 0;
    for ($i = 0; $i < 50000; $i++) {
        $sum += $map[$i];
    }
});

bench("set add/contains 50k", function () {
    $set = new Ds\Set();
    for ($i = 0; $i < 50000; $i++) {
        $set->add($i);
    }
    $hits = 0;
    for ($i = 0; $i < 50000; $i++) {
        $hits += $set->contains($i) ? 1 : 0;
    }
});

bench("heap push/pop 20k", function () {
    $heap = new Ds\Heap();
    for ($i = 0; $i < 20000; $i++) {
        $heap->push($i);
    }
    while (!$heap->isEmpty()) {
        $heap->pop();
    }
});

bench("seq shift 50k", function () {
    $seq = new Ds\Seq();
    for ($i = 0; $i < 50000; $i++) {
        $seq->push($i);
    }
    while (!$seq->isEmpty()) {
        $seq->shift();
    }
});

bench("seq unshift 20k", function () {
    $seq = new Ds\Seq();
    for ($i = 0; $i < 20000; $i++) {
        $seq->unshift($i);
    }
});

bench("map remove 50k", function () {
    $map = new Ds\Map();
    for ($i = 0; $i < 50000; $i++) {
        $map[$i] = $i;
    }
    for ($i = 0; $i < 50000; $i++) {
        $map->remove($i);
    }
});

bench("set remove 50k", function () {
    $set = new Ds\Set();
    for ($i = 0; $i < 50000; $i++) {
        $set->add($i);
    }
    for ($i = 0; $i < 50000; $i++) {
        $set->remove($i);
    }
});

bench("seq sort 50k", function () {
    $seq = new Ds\Seq();
    for ($i = 0; $i < 50000; $i++) {
        $seq->push(($i * 7919) % 50021);
    }
    $seq->sort();
});
