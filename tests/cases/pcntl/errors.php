<?php
// get_last_error starts at 0 and strerror maps known/unknown codes
var_dump(pcntl_get_last_error());
var_dump(pcntl_errno());
foreach ([0, 1, 2, 3, 13, 22, 12345] as $e) {
    echo $e, ': ', pcntl_strerror($e), "\n";
}

// invalid signal sizes for the signal API
try { pcntl_signal(0, SIG_IGN); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { pcntl_signal(32, SIG_IGN); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { pcntl_signal(SIGUSR1, 5); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { pcntl_signal_get_handler(-1); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }

// waitid argument validation
$info = [];
try { pcntl_waitid(999, 1, $info, 0); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
var_dump(pcntl_waitid(P_PID, 999999, $info, WEXITED));
var_dump(pcntl_get_last_error());

// SIG_DFL / SIG_IGN round-trip and get_handler default
var_dump(pcntl_signal(SIGWINCH, SIG_IGN));
var_dump(pcntl_signal_get_handler(SIGWINCH));
var_dump(pcntl_signal(SIGWINCH, SIG_DFL));
var_dump(pcntl_signal_get_handler(SIGWINCH));
var_dump(pcntl_signal_get_handler(SIGCHLD));
posix_kill(posix_getpid(), SIGWINCH);
var_dump(pcntl_signal_dispatch());
