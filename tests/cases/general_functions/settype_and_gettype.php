<?php
// settype() through a typed property reference and gettype() of a closed
// resource
class Test {
    public int $x;
}
$test = new Test;
$test->x = 42;
settype($test->x, 'string');
var_dump($test->x);
try {
    settype($test->x, 'array');
} catch (TypeError $e) {
    echo $e->getMessage(), "\n";
}
var_dump($test->x);

$fp = fopen(__FILE__, 'r');
fclose($fp);
var_dump(gettype($fp));

$o = new stdClass;
try {
    settype($o, 'string');
} catch (Error $e) {
    echo $e->getMessage(), "\n";
}
var_dump($o);

// C isspace in intval()'s base-0 prefix scan
var_dump(intval(" \t\n\r\f\v0b111", 0));
var_dump(intval(" \t\n\r\f\v-0b111", 0));
