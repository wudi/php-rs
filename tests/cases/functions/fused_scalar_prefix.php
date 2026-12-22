<?php
// The first argument can force a fallback even when the extra scalar is valid.
// Re-enter from the undefined-variable handler, then reuse the same call site.
$cb = static function ($v) {
    return [$v, func_get_args(), debug_backtrace()[0]['args']];
};
$log = [];
set_error_handler(function ($level, $message) use (&$log, $cb) {
    $log[] = [$message, $cb(4, 42)];
    throw new ErrorException($message);
});
foreach (['plain','ref','undef','plain'] as $mode) {
    unset($v, $alias);
    if ($mode !== 'undef') $v = 19;
    if ($mode === 'ref') $alias =& $v;
    try { $log[] = $cb($v, 35); }
    catch (ErrorException $e) { $log[] = $e->getMessage(); }
    finally { $log[] = [$v ?? 'unset', $alias ?? 'unset']; }
}
restore_error_handler();
echo json_encode($log), "\n";
