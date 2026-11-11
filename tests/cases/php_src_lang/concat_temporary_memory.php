<?php
ini_set('memory_limit', '10M');
$elems = '{}'.str_repeat(',{}', 1024*1024);
$json = '[' . $elems . ']';
var_dump(strlen($elems), strlen($json), substr($json, 0, 8), substr($json, -8));
unset($elems, $json);
$s = str_repeat('x', 100);
$alias = $s;
$ref =& $s;
$r = ($s . 'a') . 'b';
var_dump(strlen($s), $s === $alias, $s === $ref, substr($r, -3));
class StringPart {
    public function __toString(): string { echo "convert\n"; return 'part'; }
}
var_dump(('prefix' . new StringPart) . 'suffix');
