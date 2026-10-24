<?php
// socket.tcp_nodelay from the stream context reaches the connected socket
// (xp_socket.c:813); without it the option stays off.
$ctx = stream_context_create(['socket' => ['tcp_nodelay' => true]]);
$server = stream_socket_server('tcp://127.0.0.1:0');
$name = stream_socket_get_name($server, false);
$on = stream_socket_client("tcp://$name", $e, $s, 10, STREAM_CLIENT_CONNECT, $ctx);
$off = stream_socket_client("tcp://$name", $e, $s, 10, STREAM_CLIENT_CONNECT);
var_dump(socket_get_option(socket_import_stream($on), SOL_TCP, TCP_NODELAY) > 0);
var_dump(socket_get_option(socket_import_stream($off), SOL_TCP, TCP_NODELAY) > 0);
// the accepted socket inherits the listener's tcp_nodelay (xp_socket.c:867)
$srv = stream_socket_server('tcp://127.0.0.1:0', $e, $s, STREAM_SERVER_BIND | STREAM_SERVER_LISTEN, $ctx);
$c = stream_socket_client('tcp://' . stream_socket_get_name($srv, false));
$p = stream_socket_accept($srv);
var_dump(socket_get_option(socket_import_stream($p), SOL_TCP, TCP_NODELAY) > 0);
