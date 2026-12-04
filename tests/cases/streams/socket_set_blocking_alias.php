<?php
// Both registered names control the stream's blocking mode.
$server = stream_socket_server('tcp://127.0.0.1:0');
$name = stream_socket_get_name($server, false);
$client = stream_socket_client("tcp://$name");
$peer = stream_socket_accept($server);
var_dump(stream_get_meta_data($client)['blocked']);
var_dump(socket_set_blocking($client, false));
var_dump(stream_get_meta_data($client)['blocked']);
var_dump(socket_set_blocking($client, true));
var_dump(stream_get_meta_data($client)['blocked']);
fclose($client);
fclose($peer);
fclose($server);
