<?php
// basic pipes
$p = proc_open('cat', [0 => ['pipe','r'], 1 => ['pipe','w']], $pipes);
var_dump(get_resource_type($p));
var_dump(array_map('get_resource_type', $pipes));
fwrite($pipes[0], "hi\n");
fclose($pipes[0]);
var_dump(stream_get_contents($pipes[1]));
fclose($pipes[1]);
var_dump(proc_close($p));
var_dump(get_resource_type($p), is_resource($p));

// exit code 3, status before close
$p = proc_open('exit 3', [1 => ['pipe','w']], $pipes);
stream_get_contents($pipes[1]);
fclose($pipes[1]);
// wait until the child reaps: cached flips only after try_wait sees the exit
for ($i = 0; $i < 200; $i++) {
    $s = proc_get_status($p);
    if (!$s['running']) break;
    usleep(50000);
}
unset($s['pid']); var_dump($s);
$s = proc_get_status($p); unset($s['pid']); var_dump($s);
var_dump(proc_close($p));

// array command
$p = proc_open(['/bin/echo', 'hello world'], [1 => ['pipe','w']], $pipes);
var_dump(stream_get_contents($pipes[1]));
fclose($pipes[1]);
// poll: whether the echo has exited yet is otherwise a race with the parent
for ($i = 0; $i < 200; $i++) {
    $s = proc_get_status($p);
    if (!$s['running']) break;
    usleep(50000);
}
unset($s['pid']); var_dump($s);
proc_close($p);

// file descriptor
$fdp = __DIR__ . '/proc_fd.txt';
$fdw = fopen($fdp, 'w');
fwrite($fdw, "ab");
fclose($fdw);
$p = proc_open('cat', [0 => ['file', $fdp, 'r'], 1 => ['pipe','w']], $pipes);
var_dump(stream_get_contents($pipes[1]));
fclose($pipes[1]);
var_dump(proc_close($p));

// env and cwd
$p = proc_open('echo "$FOO:$HOME"', [1 => ['pipe','w']], $pipes, null, ['FOO' => 'bar']);
var_dump(stream_get_contents($pipes[1]));
fclose($pipes[1]);
proc_close($p);

// stderr pipe
$p = proc_open('echo e >&2', [2 => ['pipe','w']], $pipes);
var_dump(stream_get_contents($pipes[2]));
fclose($pipes[2]);
var_dump(proc_close($p));

// terminate: poll until the SIGTERM is delivered so the output does not
// depend on how fast the child is scheduled (the reference is flaky here)
$p = proc_open('sleep 30', [1 => ['pipe','w']], $pipes);
$s = proc_get_status($p); unset($s['pid']); var_dump($s);
var_dump(proc_terminate($p));
fclose($pipes[1]);
for ($i = 0; $i < 200; $i++) {
    $s = proc_get_status($p);
    if (!$s['running']) break;
    usleep(50000);
}
unset($s['pid']); var_dump($s);
var_dump(proc_close($p));

// errors
try { proc_open(["a\0b"], [], $pipes); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
try { proc_open([''], [], $pipes); } catch (ValueError $e) { echo $e->getMessage(), "\n"; }
