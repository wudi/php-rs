--TEST--
EvIo peeks and consumes a TCP request and observes the peer closing
--EXTENSIONS--
ev
sockets
--FILE--
<?php
$listener = stream_socket_server('tcp://127.0.0.1:0');
$client = stream_socket_client('tcp://' . stream_socket_get_name($listener, false));
$server = stream_socket_accept($listener, 1);

$sender = 'previous';
$descriptor = socket_import_stream($server);
socket_set_option($descriptor, SOL_SOCKET, SO_RCVTIMEO, ['sec' => 0, 'usec' => 10000]);
stream_set_timeout($server, 0, 1000);
var_dump(stream_socket_recvfrom($server, 2, 0, $sender), $sender);
var_dump(stream_get_meta_data($server)['timed_out']);
stream_set_blocking($server, false);
var_dump(stream_socket_recvfrom($server, 2, 0, $sender), $sender);

$loop = new EvLoop();
$watcher = $loop->io($server, Ev::READ, static function (EvIo $watcher) use ($server): void {
    $prefix = stream_socket_recvfrom($server, 2, STREAM_PEEK, $sender);
    var_dump($prefix, $sender);
    if ($prefix === 'PI') {
        var_dump(stream_socket_recvfrom($server, 1, STREAM_OOB, $urgent), $urgent);
    }
    var_dump(stream_socket_recvfrom($server, 5, 0, $sender), $sender);
    if ($prefix === '') {
        $watcher->stop();
    }
});

fwrite($client, "PING\n");
var_dump(stream_socket_sendto($client, '!', STREAM_OOB));
$read = $write = [];
$except = [$server];
var_dump(stream_select($read, $write, $except, 1));
$loop->run(Ev::RUN_ONCE);
fclose($client);
$loop->run(Ev::RUN_ONCE);
var_dump($watcher->is_active, feof($server));

fclose($server);
fclose($listener);
?>
--EXPECT--
bool(false)
NULL
bool(false)
bool(false)
NULL
int(1)
int(1)
string(2) "PI"
string(0) ""
string(1) "!"
string(0) ""
string(5) "PING
"
string(0) ""
string(0) ""
string(0) ""
string(0) ""
string(0) ""
bool(false)
bool(true)
