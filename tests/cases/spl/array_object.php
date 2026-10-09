<?php
$ao = new ArrayObject(["a" => 1, "b" => 2]);
echo count($ao), "|", $ao->count(), "\n";
$ao["c"] = 3;
echo $ao["a"], "|", $ao["c"], "|", isset($ao["b"]) ? "y" : "n", "\n";
foreach ($ao as $k => $v) { echo "$k=$v "; }
echo "\n";
$ai = new ArrayIterator(["x", "y"]);
$ai->rewind();
while ($ai->valid()) {
    echo $ai->key(), ":", $ai->current(), " ";
    $ai->next();
}
echo "\n";
$ao2 = new ArrayObject([5, 3, 1]);
$ao2->asort();
echo implode(",", $ao2->getArrayCopy()), "\n";
var_dump($ao->offsetExists("a"), $ao->offsetGet("b"));
