<?php
// Undefined match subjects must warn before dispatch, while preserving the
// handler's side effects for labels and arm bodies.
$events = [];
set_error_handler(function ($s, $message) use (&$events) {
    $events[] = [$s, $message];
    $GLOBALS['u'] = 'from-handler';
    return true;
});
$emit = function (string $name, $value) { echo $name, '=', var_export($value, true), "\n"; };

$run = function (string $name, callable $body) use ($emit) {
    try {
        $emit($name, $body());
    } catch (Throwable $e) {
        $emit($name, [get_class($e), $e->getMessage()]);
    }
};

$run('01-two-int', function () { unset($u); return match ($u) { 1 => 'one', 2 => 'two' }; });
$run('02-six-int', function () { unset($u); return match ($u) { 1 => 'one', 2 => 'two', 3 => 'three', 4 => 'four', 5 => 'five', 6 => 'six' }; });
$run('03-two-string', function () { unset($u); return match ($u) { 'a' => 'a', 'b' => 'b' }; });
$run('04-six-string', function () { unset($u); return match ($u) { 'a' => 'a', 'b' => 'b', 'c' => 'c', 'd' => 'd', 'e' => 'e', 'f' => 'f' }; });
$run('05-mixed', function () { unset($u); return match ($u) { 0 => 'zero', 'from-handler' => $GLOBALS['u'], false => 'false', null => 'null', default => 'default' }; });
$run('06-default', function () { unset($u); return match ($u) { default => $GLOBALS['u'] }; });
$run('07-no-default', function () { unset($u); return match ($u) { 'never' => 'never' }; });
$run('08-dynamic', function () { unset($u); $label = 'from-handler'; return match ($u) { $label => $GLOBALS['u'], default => 'default' }; });
$run('09-only-default', function () { unset($u); return match ($u) { default => ['body', $GLOBALS['u']] }; });
$run('10-bool-null', function () { unset($u); return match ($u) { true => 'true', false => 'false', null => ['null', $GLOBALS['u']] }; });

$emit('events', $events);
restore_error_handler();
