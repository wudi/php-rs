<?php
// requires: soap

$directory = sys_get_temp_dir() . '/soap-transport-' . bin2hex(random_bytes(8));
mkdir($directory);
$router = "$directory/soap.php";
$log = "$directory/server.log";
file_put_contents($router, <<<'PHP'
<?php
header('Content-Type: application/soap+xml');
header('X-Soap-Reply: accepted');
if ($_SERVER['REQUEST_URI'] === '/orders/new') {
    header('Set-Cookie: receipt=23;path=/orders');
}
if ($_SERVER['REQUEST_URI'] === '/orders/redirect') {
    header('Set-Cookie: redirected=1;path=/');
    header('Location: /status');
    header('Content-Length: 0');
    exit;
}
echo '<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"><s:Body><testResponse/></s:Body></s:Envelope>';
PHP);

$listener = stream_socket_server('tcp://127.0.0.1:0');
$address = stream_socket_get_name($listener, false);
fclose($listener);
$server = proc_open([PHP_BINARY, '-n', '-S', $address, $router],
    [1 => ['file', $log, 'a'], 2 => ['file', $log, 'a']], $pipes);

try {
    for ($attempt = 0; $attempt < 80; $attempt++) {
        $socket = @stream_socket_client("tcp://$address", $errno, $error, 0.1);
        if ($socket !== false) {
            fclose($socket);
            break;
        }
        usleep(25000);
    }
    if ($socket === false) {
        throw new RuntimeException('Unable to connect to the local SOAP server');
    }
    $client = new SoapClient(null, [
        'location' => "http://$address/orders/new",
        'uri' => 'urn:orders',
        'trace' => true,
        'soap_version' => SOAP_1_2,
        'connection_timeout' => 2,
        'stream_context' => stream_context_create(['http' => [
            'content_type' => 'Multipart/Related',
            'header' => ['MIME-Version: 1.0'],
        ]]),
    ]);
    $client->__setCookie('manual', 'active');
    foreach (['/orders/new', '/orders/next', '/orders/redirect'] as $path) {
        $client->__setLocation("http://$address$path");
        $client->__soapCall('test', []);
        echo str_replace($address, '[local]', $client->__getLastRequestHeaders());
        var_dump(str_contains($client->__getLastResponseHeaders(), 'X-Soap-Reply: accepted'));
    }
    $client->__setCookie('manual');
    var_dump($client->__getCookies());
} finally {
    proc_terminate($server);
    proc_close($server);
    unlink($log);
    unlink($router);
    rmdir($directory);
}
