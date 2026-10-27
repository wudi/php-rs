<?php
// synchronous queue: signals stay queued until pcntl_signal_dispatch()
pcntl_signal(SIGUSR1, function ($signo, $info) {
    echo "usr1 $signo code={$info['code']} pid=", getmypid() === $info['pid'] ? 'self' : 'other', "\n";
});
pcntl_signal(SIGUSR2, 'usr2_handler');
function usr2_handler($signo) { echo "usr2 $signo\n"; }

var_dump(pcntl_signal_get_handler(SIGUSR1) instanceof Closure);
var_dump(pcntl_signal_get_handler(SIGUSR2));
var_dump(pcntl_signal_get_handler(SIGHUP));

posix_kill(posix_getpid(), SIGUSR1);
posix_kill(posix_getpid(), SIGUSR2);
echo "before dispatch\n";
var_dump(pcntl_signal_dispatch());
echo "after dispatch\n";

// SIG_DFL / SIG_IGN are recorded verbatim and stop delivery
var_dump(pcntl_signal(SIGUSR1, SIG_IGN));
var_dump(pcntl_signal_get_handler(SIGUSR1));
posix_kill(posix_getpid(), SIGUSR1);
var_dump(pcntl_signal_dispatch());
var_dump(pcntl_signal(SIGUSR1, SIG_DFL));
var_dump(pcntl_signal_get_handler(SIGUSR1));

// invalid arguments
try { pcntl_signal(0, function () {}); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { pcntl_signal(32, function () {}); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { pcntl_signal(SIGTERM, -1); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { pcntl_signal(SIGTERM, "not callable"); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
try { pcntl_signal_get_handler(0); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
var_dump(pcntl_signal(SIGALRM, SIG_IGN));

// a throwing handler stops the drain; the rest stays queued
pcntl_signal(SIGUSR1, function ($signo) { echo "throw\n"; throw new Exception("boom"); });
pcntl_signal(SIGUSR2, function ($signo) { echo "not reached\n"; });
posix_kill(posix_getpid(), SIGUSR1);
posix_kill(posix_getpid(), SIGUSR2);
try { pcntl_signal_dispatch(); } catch (Exception $e) { echo $e->getMessage(), "\n"; }
pcntl_signal(SIGUSR2, function ($signo) { echo "delivered later\n"; });
pcntl_signal_dispatch();
