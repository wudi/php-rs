<?php
// iters: 1000000
#[AllowDynamicProperties]
class DynamicWriteTarget {}
$n = 1000000;
$object = new DynamicWriteTarget;
$object->value = 0;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) { $object->value = $i; }
echo (hrtime(true) - $t) / $n, "\n";
