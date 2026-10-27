<?php
// fork/wait/status: the parent reaps its child and decodes the status word
$pid = pcntl_fork();
if ($pid === -1) {
    echo "fork failed\n";
} elseif ($pid === 0) {
    exit(42);
} else {
    $status = 0;
    $r = pcntl_waitpid($pid, $status);
    var_dump($r === $pid);
    var_dump(pcntl_wifexited($status));
    var_dump(pcntl_wexitstatus($status));
    var_dump(pcntl_wifsignaled($status));
    var_dump(pcntl_wifstopped($status));
    var_dump(pcntl_wifcontinued($status));
    var_dump(pcntl_wtermsig($status));
    var_dump(pcntl_wstopsig($status));
}

// a killed child reports its signal instead
$pid = pcntl_fork();
if ($pid === 0) {
    sleep(10);
    exit(0);
}
posix_kill($pid, SIGKILL);
$status = 0;
var_dump(pcntl_wait($status) === $pid);
var_dump(pcntl_wifexited($status));
var_dump(pcntl_wifsignaled($status));
var_dump(pcntl_wtermsig($status));

// waitpid on a pid that is not our child
$status = 7;
var_dump(pcntl_waitpid(999999, $status));
var_dump($status);
var_dump(pcntl_get_last_error());
echo pcntl_strerror(pcntl_get_last_error()), "\n";

// waitid reports through siginfo
$pid = pcntl_fork();
if ($pid === 0) {
    exit(3);
}
$info = [];
var_dump(pcntl_waitid(P_PID, $pid, $info, WEXITED));
var_dump($info['signo'], $info['status'], $info['code']);
var_dump($info['pid'] === $pid);
