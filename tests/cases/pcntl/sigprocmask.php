<?php
// block, unblock, set the mask and read the previous one back
$before = [];
var_dump(pcntl_sigprocmask(SIG_BLOCK, [SIGUSR1], $before));
var_dump($before);

$old = [];
var_dump(pcntl_sigprocmask(SIG_BLOCK, [SIGUSR2], $old));
var_dump($old);

// a blocked signal is not queued until it is unblocked
$called = 0;
pcntl_signal(SIGUSR1, function ($signo) use (&$called) { $called++; });
posix_kill(posix_getpid(), SIGUSR1);
pcntl_signal_dispatch();
echo "called=$called\n";
$old = [];
var_dump(pcntl_sigprocmask(SIG_UNBLOCK, [SIGUSR1], $old));
var_dump($old);
pcntl_signal_dispatch();
echo "called=$called\n";

// SIG_SETMASK accepts an empty array, SIG_BLOCK does not
$old = 1;
var_dump(pcntl_sigprocmask(SIG_SETMASK, [], $old));
var_dump($old);
try { pcntl_sigprocmask(SIG_BLOCK, []); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { pcntl_sigprocmask(-1, [SIGTERM]); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
foreach ([[0], [-1], ["not a signal"], [1024]] as $bad) {
    try { pcntl_sigprocmask(SIG_BLOCK, $bad); } catch (Throwable $e) { echo $e::class, ': ', $e->getMessage(), "\n"; }
}
