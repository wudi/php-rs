--TEST--
EvIo accepts an active TLS stream for readiness but not as a regular descriptor
--EXTENSIONS--
ev
openssl
--FILE--
<?php
final class TlsUpload {
    public $context;
    public static $tls;
    public static $probe;
    public static bool $select = false;
    public static int $fdCasts = 0;

    public function stream_open($path, $mode, $options, &$opened) { return true; }
    public function stream_flush() { return true; }
    public function stream_cast($kind) {
        echo "cast=$kind\n";
        if ($kind === STREAM_CAST_FOR_SELECT) {
            return self::$select ? self::$tls : false;
        }
        return self::$fdCasts++ === 0 ? self::$probe : self::$tls;
    }
}

$server = <<<'PHP'
$ctx = stream_context_create(['ssl' => ['local_cert' => $argv[1], 'local_pk' => $argv[2]]]);
$listener = stream_socket_server('tls://127.0.0.1:0', $errno, $error, STREAM_SERVER_BIND | STREAM_SERVER_LISTEN, $ctx);
echo stream_socket_get_name($listener, false), "\n";
flush();
$client = stream_socket_accept($listener, 3);
if (!$client) { exit(2); }
stream_set_timeout($client, 3);
if (fread($client, 4) !== 'ping') { exit(3); }
fwrite($client, 'pong');
foreach (['ABCDEF', 'GHIJKL', 'MNOPQR'] as $record) {
    if (fread($client, 4) !== 'more') { exit(4); }
    fwrite($client, $record);
}
if (fread($client, 4) !== 'done') { exit(5); }
fclose($client);
PHP;

$fixtures = __DIR__ . '/../network/fixtures';
$process = proc_open([PHP_BINARY, '-n', '-r', $server, $fixtures . '/cert.pem', $fixtures . '/key.pem'],
    [1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes);
$address = trim(fgets($pipes[1]));
$context = stream_context_create(['ssl' => ['verify_peer' => false, 'verify_peer_name' => false]]);
$tls = stream_socket_client('tls://' . $address, $errno, $error, 3, STREAM_CLIENT_CONNECT, $context);
stream_set_timeout($tls, 3);
[$plain, $plainPeer] = stream_socket_pair(STREAM_PF_UNIX, STREAM_SOCK_STREAM, 0);
TlsUpload::$probe = $plain;
TlsUpload::$tls = $tls;
stream_wrapper_register('evtlsupload', TlsUpload::class);
$wrapper = fopen('evtlsupload://incoming', 'r');
set_error_handler(static function (int $level, string $message): bool { echo $message, "\n"; return true; });

var_dump(EvIo::createStopped($wrapper, Ev::READ, static function (): void {}));
TlsUpload::$select = true;
$deadline = new EvTimer(3, 0, static function (): void {
    echo "deadline expired\n";
    Ev::stop();
});
$watcher = EvIo::createStopped($wrapper, Ev::READ, static function (EvIo $watcher) use ($tls, $deadline): void {
    echo 'TLS read ', fread($tls, 4), "\n";
    $watcher->stop();
    $deadline->stop();
});
fwrite($tls, 'ping');
$watcher->start();
Ev::run();

// A one-byte read leaves the rest of the TLS record in OpenSSL. The peer
// stays connected and sends nothing else until it gets the acknowledgement.
stream_set_chunk_size($tls, 1);
fwrite($tls, 'more');
echo 'first=', fread($tls, 1), ' buffered=', stream_get_meta_data($tls)['unread_bytes'], "\n";
$direct = EvIo::createStopped($tls, Ev::READ, static function (): void {});
echo 'direct buffered=', stream_get_meta_data($tls)['unread_bytes'], ' read=', stream_get_contents($tls, 5), "\n";

fwrite($tls, 'more');
echo 'select start=', fread($tls, 1), ' buffered=', stream_get_meta_data($tls)['unread_bytes'], "\n";
$read = ['tls' => $tls];
$write = $except = [];
echo 'select=', stream_select($read, $write, $except, 0),
    ' key=', array_key_first($read), ' buffered=', stream_get_meta_data($tls)['unread_bytes'],
    ' read=', stream_get_contents($tls, 5), "\n";

fwrite($tls, 'more');
echo 'wrapped start=', fread($tls, 1), ' buffered=', stream_get_meta_data($tls)['unread_bytes'], "\n";
$wrapped = EvIo::createStopped($wrapper, Ev::READ, static function (): void {});
echo 'wrapped buffered=', stream_get_meta_data($tls)['unread_bytes'], ' read=', stream_get_contents($tls, 5), "\n";
fwrite($tls, 'done');
restore_error_handler();
fclose($tls);
echo stream_get_contents($pipes[2]);
fclose($pipes[1]);
fclose($pipes[2]);
var_dump(proc_close($process));
?>
--EXPECT--
cast=3
cast=0
cast=0
EvIo::createStopped(): Cannot represent a stream of type tcp_socket/ssl as a File Descriptor
EvIo::createStopped(): Cannot represent a stream of type user-space as a File Descriptor
NULL
cast=3
cast=3
TLS read pong
first=A buffered=0
direct buffered=5 read=BCDEF
select start=G buffered=0
select=1 key=tls buffered=5 read=HIJKL
wrapped start=M buffered=0
cast=3
cast=3
EvIo::createStopped(): 5 bytes of buffered data lost during stream conversion!
wrapped buffered=5 read=NOPQR
int(0)
