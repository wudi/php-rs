<?php
// iters: 1000000
class PropertyDimensionTarget { public array $items = [0]; }
$n = 1000000;
$object = new PropertyDimensionTarget;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $object->items[0] = $i;
}
echo (hrtime(true) - $t) / $n, "\n";
