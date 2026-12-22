<?php
ini_set('memory_limit', '8M');
class LimitedStore { public array $items = []; }
$o = new LimitedStore;
echo "start\n";
for ($i = 0; $i < 2000000; ++$i) {
    $o->items[] = $i;
}
echo "unreachable\n";
