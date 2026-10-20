<?php
$classes = [
    "LogicException", "BadFunctionCallException", "BadMethodCallException", "DomainException",
    "InvalidArgumentException", "LengthException", "OutOfRangeException", "RuntimeException",
    "OutOfBoundsException", "OverflowException", "RangeException", "UnderflowException",
    "UnexpectedValueException",
];
foreach ($classes as $c) {
    $e = new $c("msg", 3);
    echo $c, " < ", get_parent_class($e), " ", $e->getMessage(), " ", $e->getCode(), "\n";
}
try {
    throw new OutOfBoundsException("oob");
} catch (RuntimeException $e) {
    echo get_class($e), ":", $e->getMessage(), "\n";
}
