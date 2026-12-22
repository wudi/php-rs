<?php
function predicateProbe($v) {
    echo "rhs ";
    return $v;
}
function testPredicates($a, $b) {
    $x = $a === null || ($b !== false && is_string($a));
    $y = !is_int($a) && ($a === $b || predicateProbe($b) !== null);
    $z = is_array($a) || ($b === false && !is_bool($a));
    if (($a !== $b && is_string($b)) || ($a === null && is_null($b))) echo "hit ";
    echo json_encode([$x, $y, $z]), "\n";
}
foreach ([null, false, 0, '0', 'foo', [1], new stdClass] as $v) {
    testPredicates($v, $v);
    testPredicates($v, false);
    testPredicates($v, 'foo');
}
testPredicates([1], array_fill(0, 1, 1));

function &predicateRef(&$v) { return $v; }
$v = 'before';
$alias =& $v;
$alias = is_string(predicateRef($v)) && $v === 'before';
var_dump($v, !is_string($alias));
$file = fopen('php://memory', 'r');
var_dump(is_resource($file) && $v === true);
fclose($file);
var_dump(!is_resource($file) || predicateProbe(false));

class PredicateLifetime {
    public function __destruct() { echo "drop "; }
}
var_dump(is_object(new PredicateLifetime) && predicateProbe(true));
var_dump((new PredicateLifetime) !== null && predicateProbe(true));
set_error_handler(static function ($level, $message) {
    throw new Exception($message);
});
foreach ([null, 1] as $v) {
    try {
        var_dump($v === null || is_int($missing));
    } catch (Exception $e) {
        echo $e->getMessage(), "\n";
    } finally {
        echo "finally\n";
    }
}
restore_error_handler();

$i = 0;
do {
    ++$i;
} while ($i !== 5000);
do {
    if (--$i === 0) $i = null;
} while (is_int($i));
var_dump($i);

function assignPredicates($v) {
    $same = $v === '0';
    $v = is_string($v);
    $shared = 0;
    $ref =& $shared;
    $ref = $v !== false;
    $owner = new PredicateLifetime;
    $owner = is_bool($v);
    $used = ($copy = $v === true);
    var_dump($same, $v, $shared, $owner, $used, $copy);
}
assignPredicates('0');
assignPredicates(0);
