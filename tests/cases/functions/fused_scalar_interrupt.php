<?php
// requires: pcntl posix
// Re-enter a one-parameter callback with an extra argument while a call is live.
$events = [];
$cb = static function ($value) use (&$events) {
    $events[] = ['enter', func_get_args()];
    if ($value === 1) posix_kill(posix_getpid(), SIGUSR1);
    $events[] = ['leave', func_num_args(), func_get_arg(1)];
};
pcntl_async_signals(true);
pcntl_signal(SIGUSR1, function () use (&$events, $cb) {
    $events[] = 'signal';
    $cb(2, 12);
});
foreach ([0, 1, 3] as $value) $cb($value, 10 + $value);
echo json_encode($events, JSON_THROW_ON_ERROR), "\n";
