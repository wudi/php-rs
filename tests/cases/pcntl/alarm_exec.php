<?php
// alarm returns the remaining seconds of the previous alarm
var_dump(pcntl_alarm(0));
var_dump(pcntl_alarm(10));
var_dump(pcntl_alarm(0));

// a SIGALRM handler fires through an explicit dispatch after the alarm elapses
$fired = 0;
pcntl_signal(SIGALRM, function ($signo) use (&$fired) { $fired++; echo "alarm $signo\n"; });
pcntl_alarm(1);
usleep(1200000);
pcntl_signal_dispatch();
echo "fired=$fired\n";

// pcntl_exec error paths
try { pcntl_exec(""); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { pcntl_exec("/no/such/binary"); } catch (Error $e) { echo $e->getMessage(), "\n"; }
var_dump(pcntl_get_last_error());
echo pcntl_strerror(pcntl_get_last_error()), "\n";

// the child really replaces itself
$pid = pcntl_fork();
if ($pid === 0) {
    pcntl_exec("/bin/echo", ["exec", "works"]);
    exit(9);
}
$status = 0;
pcntl_waitpid($pid, $status);
var_dump(pcntl_wexitstatus($status));

// pcntl_errno is an alias of pcntl_get_last_error
var_dump(pcntl_errno() === pcntl_get_last_error());
