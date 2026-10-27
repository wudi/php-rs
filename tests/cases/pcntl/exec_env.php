<?php
// $env_vars omitted: the child inherits the parent's environment
putenv("PCNTL_PROBE=hello");
$pid = pcntl_fork();
if ($pid === 0) {
    pcntl_exec("/bin/sh", ["-c", 'echo "inherited=$PCNTL_PROBE"']);
    echo "exec failed\n";
    exit(1);
}
$status = 0;
pcntl_waitpid($pid, $status);
var_dump(pcntl_wexitstatus($status));

// $env_vars given: it replaces the environment outright
$pid = pcntl_fork();
if ($pid === 0) {
    pcntl_exec("/bin/sh", ["-c", 'echo "only=${ONLY-unset} probe=${PCNTL_PROBE-unset}"'], ["ONLY=one"]);
    exit(1);
}
pcntl_waitpid($pid, $status);
var_dump(pcntl_wexitstatus($status));
echo "parent=", getenv("PCNTL_PROBE"), "\n";

// an explicit empty $args still means "no arguments, inherit the env"
$pid = pcntl_fork();
if ($pid === 0) {
    pcntl_exec("/bin/echo", [], ["ONLY=two"]);
    exit(1);
}
pcntl_waitpid($pid, $status);
var_dump(pcntl_wexitstatus($status));
