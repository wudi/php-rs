<?php
ini_set('default_socket_timeout', '0');
$server = stream_socket_server('tcp://127.0.0.1:0');
var_dump(stream_socket_accept($server));
var_dump(stream_socket_accept($server, null));
