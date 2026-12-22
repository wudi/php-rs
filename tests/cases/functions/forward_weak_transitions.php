<?php
// Reuse each call site across exact values, coercions and errors. A
// diagnostic must expose the real callee to the reentrant handler.
function echoInt(int $n): int { return $n; }
function echoFloat(int $n): float { return $n; }
function resultInt($n): int { return $n; }
function resultFloat($n): float { return $n; }
final class Relay {
    public static function echoInt(int $n): int { return $n; }
    public static function echoFloat(int $n): float { return $n; }
}
set_error_handler(function ($level, $text) {
    echo $level, ' ', $text, ' ', debug_backtrace(DEBUG_BACKTRACE_IGNORE_ARGS, 2)[1]['function'], "\n";
    return true;
});
foreach ([7, '7', 8, 1.5, 2, '9.6', PHP_INT_MAX, PHP_INT_MIN, null, 'hi', 4, false, [], 0, -1] as $n) {
    try { var_dump(echoInt($n)); } catch (TypeError $e) { echo get_class($e), "\n"; }
    try { var_dump(echoFloat($n)); } catch (TypeError $e) { echo get_class($e), "\n"; }
    try { var_dump(resultInt($n)); } catch (TypeError $e) { echo get_class($e), "\n"; }
    try { var_dump(resultFloat($n)); } catch (TypeError $e) { echo get_class($e), "\n"; }
    try { var_dump(Relay::echoInt($n)); } catch (TypeError $e) { echo get_class($e), "\n"; }
    try { var_dump(Relay::echoFloat($n)); } catch (TypeError $e) { echo get_class($e), "\n"; }
}
restore_error_handler();
