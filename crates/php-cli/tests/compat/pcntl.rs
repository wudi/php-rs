#[test]
fn alarm_exec() {
    super::Case::new("pcntl/alarm_exec.php", r#"<?php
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
"#)
        .check(r#"int(0)
int(0)
int(10)
alarm 14
fired=1

Warning: pcntl_exec(): Error has occurred: (errno 2) No such file or directory in Standard input code on line 16

Warning: pcntl_exec(): Error has occurred: (errno 2) No such file or directory in Standard input code on line 17
int(2)
No such file or directory
exec works
int(0)
bool(true)
"#.as_bytes(), 0);
}

#[test]
fn async_signals() {
    super::Case::new(
        "pcntl/async_signals.php",
        r#"<?php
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
"#,
    )
    .check(
        r#"bool(true)
async 30
after kill
after op
bool(true)
bool(false)
bool(false)
bool(true)
async boom
recovered
bool(true)
called=0
called=1
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn errors() {
    super::Case::new("pcntl/errors.php", r#"<?php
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
"#)
        .check(r#"int(0)
int(0)
0: Undefined error: 0
1: Operation not permitted
2: No such file or directory
3: No such process
13: Permission denied
22: Invalid argument
12345: Unknown error: 12345
pcntl_signal(): Argument #1 ($signal) must be greater than or equal to 1
pcntl_signal(): Argument #1 ($signal) must be less than 32
pcntl_signal(): Argument #2 ($handler) must be either SIG_DFL or SIG_IGN when an integer value is given
pcntl_signal_get_handler(): Argument #1 ($signal) must be between 1 and 31
bool(false)
int(10)
bool(true)
int(1)
bool(true)
int(0)
int(0)
bool(true)
"#.as_bytes(), 0);
}

#[test]
fn exec_env() {
    super::Case::new("pcntl/exec_env.php", r#"<?php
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
"#)
        .check(b"inherited=hello\nint(0)\nonly=unset probe=unset\nint(0)\nparent=hello\n\nint(0)\n", 0);
}

#[test]
fn fork_socket() {
    super::Case::new(
        "pcntl/fork_socket.php",
        r#"<?php
// a forked child can still use a socket the parent opened
$srv = stream_socket_server("tcp://127.0.0.1:0", $errno, $errstr);
$name = stream_socket_get_name($srv, false);
$pid = pcntl_fork();
if ($pid === 0) {
    $conn = @stream_socket_accept($srv, 5);
    if ($conn === false) { exit(1); }
    fwrite($conn, "hello from child\n");
    fclose($conn);
    exit(0);
}
usleep(100000);
$c = stream_socket_client("tcp://$name", $errno, $errstr, 5);
echo fgets($c);
fclose($c);
$status = 0;
pcntl_waitpid($pid, $status);
var_dump(pcntl_wexitstatus($status));
fclose($srv);
"#,
    )
    .check(b"hello from child\nint(0)\n", 0);
}

#[test]
fn fork_state() {
    super::Case::new(
        "pcntl/fork_state.php",
        r#"<?php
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
"#,
    )
    .check(
        r#"parent before 6
server ok
child n=6 call=7
child name=same
child exit=8
parent after 7 n=7
bool(true)
int(9)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn fork_wait() {
    super::Case::new(
        "pcntl/fork_wait.php",
        r#"<?php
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
"#,
    )
    .check(
        r#"bool(true)
bool(true)
int(42)
bool(false)
bool(false)
bool(false)
int(0)
int(42)
bool(true)
bool(false)
bool(true)
int(9)
int(-1)
int(7)
int(10)
No child processes
bool(true)
int(20)
int(3)
int(1)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn inherited_functions_fork() {
    super::Case::new(
        "pcntl/inherited_functions_fork.php",
        r#"<?php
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
"#,
    )
    .check(b"child 2080\nbool(true)\nbool(false)\nint(0)\n", 0);
}

#[test]
fn priority() {
    super::Case::new("pcntl/priority.php", r#"<?php
// getpriority/setpriority round-trip and the error paths
$p = pcntl_getpriority();
var_dump(is_int($p));
var_dump(pcntl_getpriority(0, PRIO_PROCESS) === $p);
var_dump(pcntl_getpriority(posix_getpid(), PRIO_PGRP));
var_dump(pcntl_setpriority(10));
var_dump(pcntl_getpriority());
var_dump(pcntl_setpriority($p));

// process-specific is the same knob
var_dump(pcntl_setpriority(5, 0, PRIO_PROCESS));
var_dump(pcntl_getpriority(0, PRIO_PROCESS));
var_dump(pcntl_setpriority($p, 0, PRIO_PROCESS));

try { pcntl_getpriority(0, 99); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { pcntl_setpriority(0, 0, -1); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
var_dump(pcntl_getpriority(999999));
var_dump(pcntl_get_last_error());
echo pcntl_strerror(pcntl_get_last_error()), "\n";
var_dump(pcntl_setpriority(0, 999999));
var_dump(pcntl_get_last_error());
echo pcntl_strerror(pcntl_get_last_error()), "\n";
"#)
        .check(r#"bool(true)
bool(true)
int(0)
bool(true)
int(10)

Warning: pcntl_setpriority(): Error 13: Only a super user may attempt to increase the process priority in Standard input code on line 9
bool(false)

Warning: pcntl_setpriority(): Error 13: Only a super user may attempt to increase the process priority in Standard input code on line 12
bool(false)
int(10)

Warning: pcntl_setpriority(): Error 13: Only a super user may attempt to increase the process priority in Standard input code on line 14
bool(false)
pcntl_getpriority(): Argument #2 ($mode) must be one of PRIO_PGRP, PRIO_USER, PRIO_PROCESS or PRIO_DARWIN_THREAD
pcntl_setpriority(): Argument #3 ($mode) must be one of PRIO_PGRP, PRIO_USER, PRIO_PROCESS or PRIO_DARWIN_THREAD

Warning: pcntl_getpriority(): Error 3: No process was located using the given parameters in Standard input code on line 18
bool(false)
int(3)
No such process

Warning: pcntl_setpriority(): Error 3: No process was located using the given parameters in Standard input code on line 21
bool(false)
int(3)
No such process
"#.as_bytes(), 0);
}

#[test]
fn qos() {
    super::Case::new("pcntl/qos.php", r#"<?php
// Darwin QoS classes are exposed as the Pcntl\QosClass enum
var_dump(enum_exists('Pcntl\QosClass'));
var_dump(pcntl_getqos_class());
var_dump(pcntl_getqos_class() === Pcntl\QosClass::UserInteractive);
var_dump(Pcntl\QosClass::cases());
var_dump(pcntl_setqos_class(Pcntl\QosClass::Background));
var_dump(pcntl_getqos_class());
var_dump(pcntl_setqos_class(Pcntl\QosClass::UserInitiated));
var_dump(pcntl_getqos_class());

foreach ((new ReflectionEnum('Pcntl\QosClass'))->getCases() as $c) {
    echo $c->getName(), "\n";
}
try { pcntl_setqos_class(); } catch (ArgumentCountError $e) { echo $e->getMessage(), "\n"; }
try { pcntl_setqos_class(Pcntl\QosClass::Default, 1); } catch (ArgumentCountError $e) { echo $e->getMessage(), "\n"; }
try { pcntl_setqos_class("nope"); } catch (TypeError $e) { echo $e->getMessage(), "\n"; }
var_dump(pcntl_getqos_class());
"#)
        .check(r#"bool(true)
enum(Pcntl\QosClass::Default)
bool(false)
array(5) {
  [0]=>
  enum(Pcntl\QosClass::UserInteractive)
  [1]=>
  enum(Pcntl\QosClass::UserInitiated)
  [2]=>
  enum(Pcntl\QosClass::Default)
  [3]=>
  enum(Pcntl\QosClass::Utility)
  [4]=>
  enum(Pcntl\QosClass::Background)
}
NULL
enum(Pcntl\QosClass::Background)
NULL
enum(Pcntl\QosClass::UserInitiated)
UserInteractive
UserInitiated
Default
Utility
Background
pcntl_setqos_class() expects at most 1 argument, 2 given
pcntl_setqos_class(): Argument #1 ($qos_class) must be of type Pcntl\QosClass, string given
enum(Pcntl\QosClass::Default)
"#.as_bytes(), 0);
}

#[test]
fn signal_queue() {
    super::Case::new("pcntl/signal_queue.php", r#"<?php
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
"#)
        .check(r#"bool(true)
string(12) "usr2_handler"
int(0)
before dispatch
usr1 30 code=0 pid=self
usr2 31
bool(true)
after dispatch
bool(true)
int(1)
bool(true)
bool(true)
int(0)
pcntl_signal(): Argument #1 ($signal) must be greater than or equal to 1
pcntl_signal(): Argument #1 ($signal) must be less than 32
pcntl_signal(): Argument #2 ($handler) must be either SIG_DFL or SIG_IGN when an integer value is given
pcntl_signal(): Argument #2 ($handler) must be of type callable|int, string given
pcntl_signal_get_handler(): Argument #1 ($signal) must be between 1 and 31
bool(true)
throw
boom
delivered later
"#.as_bytes(), 0);
}

#[test]
fn sigprocmask() {
    super::Case::new("pcntl/sigprocmask.php", r#"<?php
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
"#)
        .check(r#"bool(true)
array(0) {
}
bool(true)
array(1) {
  [0]=>
  int(30)
}
called=1
bool(true)
array(1) {
  [0]=>
  int(31)
}
called=1
bool(true)
array(1) {
  [0]=>
  int(31)
}
pcntl_sigprocmask(): Argument #2 ($signals) must not be empty
pcntl_sigprocmask(): Argument #1 ($mode) must be one of SIG_BLOCK, SIG_UNBLOCK, or SIG_SETMASK
ValueError: pcntl_sigprocmask(): Argument #2 ($signals) signals must be between 1 and 31
ValueError: pcntl_sigprocmask(): Argument #2 ($signals) signals must be between 1 and 31
TypeError: pcntl_sigprocmask(): Argument #2 ($signals) signals must be of type int, string given
ValueError: pcntl_sigprocmask(): Argument #2 ($signals) signals must be between 1 and 31
"#.as_bytes(), 0);
}
