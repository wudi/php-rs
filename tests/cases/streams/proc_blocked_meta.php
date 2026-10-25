<?php
// bug72853: stream_set_blocking flips O_NONBLOCK on the descriptor and
// stream_get_meta_data reads the flag back (plain_wrapper.c:730, 1034).
$descs = [0 => ['pipe', 'r'], 1 => ['pipe', 'w']];
$p = proc_open('true', $descs, $pipes, '.', null, null);
stream_set_blocking($pipes[1], false);
var_dump(stream_get_meta_data($pipes[1])['blocked']);
stream_set_blocking($pipes[1], true);
var_dump(stream_get_meta_data($pipes[1])['blocked']);
fclose($pipes[1]);
fclose($pipes[0]);
proc_close($p);
