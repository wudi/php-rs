--TEST--
Stream operations validate EvIo views and output arguments before consuming input
--EXTENSIONS--
ev
--FILE--
<?php
class PeerAddress
{
    public string $address = 'last packet';
}

class PreviousPacket
{
    public function __construct(private $socket) {}

    public function __destruct()
    {
        echo "released ", stream_get_meta_data($this->socket)['stream_type'], "\n";
    }
}

[$owner, $peer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
$watcher = EvIo::createStopped($owner, Ev::READ, static function (): void {});
$view = $watcher->fd;
stream_set_blocking($view, false);
$remote = new PreviousPacket($view);
try {
    stream_socket_recvfrom($view, 0, STREAM_PEEK, $remote);
} catch (ValueError $error) {
    echo $error->getMessage(), "\n";
}
var_dump($remote);

$remote = 'last packet';
var_dump(stream_socket_recvfrom($view, 1, 0, $remote), $remote);
$packet = new PeerAddress();
try {
    stream_socket_recvfrom($view, 0, 0, $packet->address);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
var_dump($packet->address);

fclose($view);
$remote = 'last packet';
try {
    stream_socket_recvfrom($view, 0, 0, $remote);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
var_dump($remote);
try {
    stream_socket_accept($view, NAN);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
fwrite($peer, 'OK');
var_dump(fread($owner, 2));
fclose($owner);
fclose($peer);

$receiver = stream_socket_server('udp://127.0.0.1:0', $errno, $error, STREAM_SERVER_BIND);
$sender = stream_socket_server('udp://127.0.0.1:0', $errno, $error, STREAM_SERVER_BIND);
$receiverAddress = stream_socket_get_name($receiver, false);
$senderAddress = stream_socket_get_name($sender, false);
stream_set_blocking($receiver, false);
$loop = new EvLoop();
$watcher = $loop->io($receiver, Ev::READ, static function (EvIo $watcher) use ($receiver, $senderAddress): void {
    var_dump(stream_socket_recvfrom($receiver, 1, STREAM_PEEK, $peeked), $peeked === $senderAddress);
    $packet = new PeerAddress();
    try {
        stream_socket_recvfrom($receiver, 2, 0, $packet->address);
    } catch (TypeError $error) {
        echo $error->getMessage(), "\n";
    }
    var_dump($packet->address === $senderAddress);
    var_dump(stream_socket_recvfrom($receiver, 2, 0, $confirmed), $confirmed === $senderAddress);
    $watcher->stop();
});
stream_socket_sendto($sender, 'ab', 0, $receiverAddress);
stream_socket_sendto($sender, 'cd', 0, $receiverAddress);
$loop->run(Ev::RUN_ONCE);
fclose($receiver);
fclose($sender);

$file = tmpfile();
fwrite($file, 'abcdef');
rewind($file);
$watcher = EvIo::createStopped($file, Ev::READ, static function (): void {});
$view = $watcher->fd;
$destination = fopen('php://memory', 'w+');
fclose($destination);
try {
    stream_copy_to_stream($view, $destination, 2, 3);
} catch (TypeError $error) {
    echo $error->getMessage(), "\n";
}
var_dump(ftell($view), fread($view, 2));
$destination = tmpfile();
var_dump(stream_copy_to_stream($view, $destination, 2, 3));
rewind($destination);
var_dump(stream_get_contents($destination));
fclose($destination);
fclose($view);
fclose($file);
?>
--EXPECT--
released STDIO
stream_socket_recvfrom(): Argument #2 ($length) must be greater than 0
NULL
bool(false)
NULL
Cannot assign null to reference held by property PeerAddress::$address of type string
string(11) "last packet"
stream_socket_recvfrom(): Argument #1 ($socket) must be an open stream resource
string(11) "last packet"
stream_socket_accept(): Argument #1 ($socket) must be an open stream resource
string(2) "OK"
string(1) "a"
bool(true)
Cannot assign null to reference held by property PeerAddress::$address of type string
bool(true)
string(2) "cd"
bool(true)
stream_copy_to_stream(): Argument #2 ($to) must be an open stream resource
int(0)
string(2) "ab"
int(2)
string(2) "de"
