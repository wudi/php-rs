<?php
// Keep the array and call sites fixed while varying builtin and method resolution.
namespace PredicateScope;

final class ClosedGate {
    public static function qualified($row) { return \is_array($row) || $row instanceof \ArrayAccess; }
    public static function fallback($row) { return is_array($row) || $row instanceof \ArrayAccess; }
}
class OpenGate {
    public static function qualified($row) { return \is_array($row) || $row instanceof \ArrayAccess; }
    public static function fallback($row) { return is_array($row) || $row instanceof \ArrayAccess; }
}
class OverrideGate extends OpenGate {
    public static function qualified($row) { return false; }
}

$case = $argv[1];
$shadowCalls = 0;
if ($case === 'shadow') {
    function is_array($value) {
        global $shadowCalls;
        ++$shadowCalls;
        return false;
    }
}
$row = ['tier' => 'one'];
$count = 0;
$n = 35000;
switch ($case) {
    case 'closed-qualified':
        for ($i = 0; $i < $n; ++$i) $count += ClosedGate::qualified($row);
        break;
    case 'closed-fallback':
    case 'shadow':
        for ($i = 0; $i < $n; ++$i) $count += ClosedGate::fallback($row);
        break;
    case 'open-qualified':
        for ($i = 0; $i < $n; ++$i) $count += OpenGate::qualified($row);
        break;
    case 'open-fallback':
        for ($i = 0; $i < $n; ++$i) $count += OpenGate::fallback($row);
        break;
    case 'override':
        for ($i = 0; $i < $n; ++$i) $count += OverrideGate::qualified($row);
        break;
    default:
        throw new \InvalidArgumentException($case);
}
if ($count !== ($case === 'override' || $case === 'shadow' ? 0 : $n)
    || $shadowCalls !== ($case === 'shadow' ? $n : 0)) {
    throw new \LogicException('Unexpected predicate behavior');
}
echo $count, ' ', $shadowCalls, "\n";
