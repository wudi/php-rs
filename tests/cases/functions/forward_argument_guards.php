<?php
declare(strict_types=1);
function forwardValue($x) { return $x; }
function forwardTyped(int|array $x): int|array { return $x; }
function forwardFloat(float $x): float { return $x; }
function widenResult(int $x): float { return $x; }
function rejectResult($x): int { return $x; }
function byAlias(&$x) { return $x; }
function &returnAlias(&$x) { return $x; }
function hasFinally($x) { try { return $x; } finally { echo 'cleanup ', $x, "\n"; } }
function observeInput($x) { echo 'evaluated ', $x, "\n"; return $x; }
function defaultValue($x = 44) { return $x; }
function extraParams($x, $y) { return $x; }
final class FixedArgument {
    public static function relay($x): mixed { return $x; }
}
class ArgumentBase { public static function relay($x) { return $x; } }
class ArgumentChild extends ArgumentBase {
    public static function relay($x) { return 'child'; }
}
foreach ([false, true, null, 0, -5, 1.25, 'ok', [1,2], new stdClass] as $v) {
    var_dump(forwardValue($v), FixedArgument::relay($v));
}
for ($i = 0; $i < 4; ++$i) {
    $a = [4, 5];
    $b = forwardTyped($a);
    ++$b[0];
    $c = FixedArgument::relay($a);
    $c[] = 6;
    echo json_encode([$a, $b, $c]), "\n";
    var_dump(forwardFloat(3), widenResult(4), forwardTyped($i));
    var_dump(ArgumentChild::relay($i), forwardValue(x: $i), forwardValue(...[$i]));
    var_dump(hasFinally($i), forwardValue($i, observeInput($i)), defaultValue());
    foreach (['x', 4.5] as $bad) {
        try { rejectResult($bad); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
        try { forwardTyped($bad); } catch (TypeError $e) { echo get_class($e), "\n"; }
    }
    try { extraParams($i); } catch (ArgumentCountError $e) { echo get_class($e), "\n"; }
}
$arr = [9];
$r =& $arr;
$b = forwardValue($r);
++$b[0];
$c = byAlias($r);
++$c[0];
$d =& returnAlias($r);
++$d[0];
echo json_encode([$arr, $b, $c, $d]), "\n";
set_error_handler(function ($n, $s) { echo $s, "\n"; return true; });
var_dump(forwardValue($undefined));
restore_error_handler();
