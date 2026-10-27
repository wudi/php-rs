<?php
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
