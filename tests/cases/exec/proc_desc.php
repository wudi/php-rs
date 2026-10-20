<?php
// proc_open descriptor specs beyond pipe/file/redirect: null, socket, pty.

// ["null"]: child fd on /dev/null, no $pipes entry (parent has no end)
$p = proc_open('cat', [0 => ['null'], 1 => ['pipe','w']], $pipes);
var_dump(array_keys($pipes));
var_dump(stream_get_contents($pipes[1]));
fclose($pipes[1]);
var_dump(proc_close($p));

// ["null"] stdout discards the child's output
$p = proc_open('echo x', [1 => ['null']], $pipes);
var_dump(array_keys($pipes));
var_dump(proc_close($p));

// ["socket"]: one socketpair per fd; parent end is readable and writable.
// cat echoes what arrives on its stdin (pair A) to its stdout (pair B).
$p = proc_open('cat', [0 => ['socket'], 1 => ['socket']], $pipes);
var_dump(array_map('get_resource_type', $pipes));
var_dump(fwrite($pipes[0], "sock data"));
fclose($pipes[0]);
var_dump(stream_get_contents($pipes[1]));
fclose($pipes[1]);
var_dump(proc_close($p));

// ["pty"]: one pty for the call; every fd's parent end is a dup of the same
// master, so the child's output (ONLCR) and the line-discipline echo of input
// written to any fd come back on all of them.
$p = proc_open('echo hi; exit 7', [0 => ['pty'], 1 => ['pty'], 2 => ['pty']], $pipes);
var_dump(count($pipes));
var_dump(array_map('get_resource_type', $pipes));
var_dump(stream_get_contents($pipes[1]));
var_dump(stream_get_contents($pipes[2]));
var_dump(proc_close($p));

// writing to the pty master is echoed by the terminal (ECHO) onto every fd
$p = proc_open('sleep 30', [0 => ['pty'], 1 => ['pty'], 2 => ['pty']], $pipes);
var_dump(fwrite($pipes[0], "x\n"));
$buf = '';
for ($i = 0; $i < 40; $i++) {
    $c = fread($pipes[1], 64);
    if ($c !== false && $c !== '') {
        $buf .= $c;
        if (str_contains($buf, "\n")) break;
    }
    usleep(50000);
}
var_dump($buf);
// no proc_get_status here: it would reap the SIGTERM without caching it, and
// proc_close would then return -1 (proc_open.c waitpid_cached)
proc_terminate($p);
var_dump(proc_close($p));

// mixed: pipe stdin, pty stdout
$p = proc_open('cat', [0 => ['pipe','r'], 1 => ['pty']], $pipes);
var_dump(array_keys($pipes));
var_dump(fwrite($pipes[0], "mix\n"));
fclose($pipes[0]);
var_dump(stream_get_contents($pipes[1]));
fclose($pipes[1]);
var_dump(proc_close($p));

// extra elements after the type are ignored
foreach (['null', 'socket', 'pty'] as $t) {
    $p = proc_open('echo a', [1 => [$t, 'extra']], $pipes);
    var_dump(get_resource_type($p));
    if (isset($pipes[1])) {
        stream_get_contents($pipes[1]);
        fclose($pipes[1]);
    }
    proc_close($p);
}

// unknown type
$p = proc_open('echo a', [1 => ['bogus']], $pipes);
var_dump($p);
