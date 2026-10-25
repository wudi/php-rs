<?php
// xp_socket.c:101: EWOULDBLOCK on a non-blocking stream is a 0-byte write, so
// fwrite() reports int(0) rather than failing.
[$a, $b] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, STREAM_IPPROTO_IP);
stream_set_blocking($a, false);
$str = str_repeat('a', 1000000);
var_dump(fwrite($a, $str));
var_dump(fwrite($a, $str));
var_dump(fwrite($a, 'x'));
