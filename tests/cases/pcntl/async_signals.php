<?php
// asynchronous delivery: the handler runs at the next opcode boundary
pcntl_async_signals(true);
var_dump(pcntl_async_signals());
pcntl_signal(SIGUSR1, function ($signo) { echo "async $signo\n"; });
posix_kill(posix_getpid(), SIGUSR1);
echo "after kill\n";
$i = 0;
$i++;
echo "after op\n";

// returning the previous setting
var_dump(pcntl_async_signals(false));
var_dump(pcntl_async_signals());
var_dump(pcntl_async_signals(true));
var_dump(pcntl_async_signals(null));

// a handler that throws unwinds the interrupted code
pcntl_signal(SIGUSR2, function ($signo) { throw new Exception("async boom"); });
try {
    posix_kill(posix_getpid(), SIGUSR2);
    echo "not reached\n";
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
echo "recovered\n";

// disable again and confirm the signal is only delivered by an explicit dispatch
var_dump(pcntl_async_signals(false));
$called = 0;
pcntl_signal(SIGUSR1, function ($signo) use (&$called) { $called++; });
posix_kill(posix_getpid(), SIGUSR1);
echo "called=$called\n";
pcntl_signal_dispatch();
echo "called=$called\n";
