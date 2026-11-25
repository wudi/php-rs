<?php
// iters: 200000
class NativeReferenceStorage {
    public $value;
}
$storage = new NativeReferenceStorage;
$array = new ArrayObject($storage);
$value = 1;
$n = 200000;
$t = hrtime(true);
for ($i = 0; $i < $n; $i++) {
    $array['value'] =& $value;
}
echo (hrtime(true) - $t) / $n, "\n";
