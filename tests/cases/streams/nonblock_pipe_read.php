<?php
// plain_wrapper.c:463: a read on a non-blocking pipe with no data is a
// transient error (EAGAIN), which the op reports as 0 bytes, not a notice.
// Keep the child alive until stdin is closed below. An immediately exiting
// child races EAGAIN against EOF, including on the reference interpreter.
$p = proc_open('cat', [0 => ['pipe', 'r'], 1 => ['pipe', 'w']], $pipes);
stream_set_blocking($pipes[1], false);
var_dump(stream_get_contents($pipes[1]));
var_dump(stream_get_meta_data($pipes[1])['eof']);
stream_set_blocking($pipes[1], true);
fclose($pipes[1]);
fclose($pipes[0]);
proc_close($p);
