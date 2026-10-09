<?php
echo serialize(1), "|", serialize(1.5), "|", serialize("hi"), "|", serialize(true), "|", serialize(null), "\n";
echo serialize([1, "two", 3.5]), "\n";
echo serialize(["a" => 1, "b" => [2, 3]]), "\n";
var_dump(unserialize('i:42;'), unserialize('s:2:"hi";'), unserialize('a:2:{i:0;i:1;s:1:"a";i:2;}'));
echo unserialize(serialize(["x" => [1, 2]]))["x"][1], "\n";
