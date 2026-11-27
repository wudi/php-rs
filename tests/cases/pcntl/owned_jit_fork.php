<?php
// A child can execute inherited hot code and compile a previously cold function.
function inherited_hot($x) { return $x + 1; }
function child_cold($x) { return $x * 3 + 2; }
for ($i = 0; $i < 64; $i++) inherited_hot($i);
$pid = pcntl_fork();
if ($pid === 0) {
    $sum = 0;
    for ($i = 0; $i < 32; $i++) $sum += child_cold($i) + inherited_hot($i);
    echo "child $sum\n";
    exit(0);
}
pcntl_waitpid($pid, $status);
var_dump(pcntl_wifexited($status), pcntl_wifsignaled($status), pcntl_wexitstatus($status));
