<?php
// cast.c:333: handing a buffered stream to proc_open warns about the bytes
// the child will never see.
$s = popen('printf "1\n2\n3\n"', 'r');
fgets($s);
$p = proc_open('cat', [0 => $s, 1 => ['pipe', 'w']], $pipes);
var_dump(stream_get_contents($pipes[1]));
