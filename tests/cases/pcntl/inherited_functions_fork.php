<?php
// The child calls functions used before the fork and ones first used in the child.
function before_fork($x) { return $x + 1; }
function child_only($x) { return $x * 3 + 2; }
for ($i = 0; $i < 64; $i++) before_fork($i);
$pid = pcntl_fork();
if ($pid === 0) {
    $sum = 0;
    for ($i = 0; $i < 32; $i++) $sum += child_only($i) + before_fork($i);
    echo "child $sum\n";
    exit(0);
}
pcntl_waitpid($pid, $status);
var_dump(pcntl_wifexited($status), pcntl_wifsignaled($status), pcntl_wexitstatus($status));
