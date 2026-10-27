<?php
// the forked child is a working interpreter: classes, closures and inherited
// resources keep working, and the parent's copy is untouched
class Counter {
    public function __construct(public int $n = 0) {}
    public function inc(): int { return ++$this->n; }
}
$c = new Counter(5);
$f = function () use ($c) { return $c->inc(); };
$c->inc();
echo "parent before {$c->n}\n";

$srv = stream_socket_server("tcp://127.0.0.1:0", $errno, $errstr);
$name = stream_socket_get_name($srv, false);
echo str_contains($name, '127.0.0.1') ? "server ok\n" : "server bad\n";

$pid = pcntl_fork();
if ($pid === 0) {
    echo "child n={$c->n} call=", $f(), "\n";
    echo "child name=", stream_socket_get_name($srv, false) === $name ? "same" : "diff", "\n";
    $c->inc();
    exit($c->n);
}
$status = 0;
pcntl_waitpid($pid, $status);
echo "child exit=", pcntl_wexitstatus($status), "\n";
echo "parent after ", $f(), " n={$c->n}\n";

// a child that dies by signal leaves the parent's queue alone
$pid = pcntl_fork();
if ($pid === 0) {
    posix_kill(posix_getpid(), SIGKILL);
    exit(1);
}
pcntl_waitpid($pid, $status);
var_dump(pcntl_wifsignaled($status), pcntl_wtermsig($status));
fclose($srv);
