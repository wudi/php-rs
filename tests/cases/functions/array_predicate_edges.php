<?php
declare(strict_types=1);

function arrayGate($a) { return is_array($a) || otherGate($a); }
function otherGate($a) { echo "fallback ", get_debug_type($a), "\n"; return $a instanceof ArrayAccess; }
function keyGate(array $a, $k): bool { return array_key_exists($k, $a); }
function wrongResult($a): int { return is_array($a); }
function wrongInput(string $a): bool { return is_array($a); }
function byRef(&$a) { return is_array($a); }
function afterTest($a) {
    $yes = is_array($a) || otherGate($a);
    echo "after\n";
    return !$yes;
}
function cleanupGate($a) {
    try { return is_array($a) || otherGate($a); }
    finally { echo "finally\n"; }
}
function observe($x) { echo "arg\n"; return $x; }
final class ArrayPredicates {
    public static function accepts($a): bool { return is_array($a) || otherGate($a); }
    public static function contains($a, $k) { return array_key_exists($k, $a); }
}
class ParentGate { public static function accepts($a) { return is_array($a); } }
class ChildGate extends ParentGate { public static function accepts($a) { echo "override\n"; return false; } }

$n = 7;
$row = ['nil' => null, 'ref' => &$n, 2 => false, '02' => 3];
foreach ([$row, [], new ArrayObject(), false, $row] as $x) {
    var_dump(arrayGate($x), ArrayPredicates::accepts($x), afterTest($x), cleanupGate($x));
}
foreach (['nil', 'ref', 2, '2', '02', 0, 'missing', 'ref'] as $k) {
    var_dump(keyGate($row, $k), ArrayPredicates::contains($row, $k));
}
var_dump(ChildGate::accepts($row), keyGate(k: observe('nil'), a: observe($row)));
var_dump(keyGate(...[$row, 'nil']), byRef($row));
$alias =& $row;
var_dump(arrayGate($alias), ArrayPredicates::accepts($alias));
foreach ([1, 2] as $pass) {
    try { wrongResult($row); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
    try { wrongInput($row); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
    try { keyGate($row, []); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
}

// A cold expression can still require heap-backed frame slots.
$vars = [];
for ($i = 0; $i < 600; ++$i) $vars[] = '($v' . $i . ' = 1)';
eval('function wideGate($a) { return is_array($a) || (' . implode(' + ', $vars) . '); }');
for ($i = 0; $i < 3; ++$i) var_dump(wideGate([]));
$stream = fopen('php://memory', 'r');
set_error_handler(function ($n, $message) use ($stream) {
    $id = (int) $stream;
    if ($message === "Resource ID#$id used as offset, casting to integer ($id)") {
        $message = "resource converted to its own ID";
    }
    echo $n, ' ', $message, "\n";
    return true;
});
foreach ([null, 2.25, true, $stream] as $key) {
    var_dump(keyGate($row, $key), ArrayPredicates::contains($row, $key));
}
fclose($stream);
restore_error_handler();
