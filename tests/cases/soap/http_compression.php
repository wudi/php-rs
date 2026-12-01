<?php
// requires: soap zlib

if (PHP_SAPI === 'cli-server') {
    $mode = trim($_SERVER['REQUEST_URI'], '/');
    $requestEncoding = $_SERVER['HTTP_CONTENT_ENCODING'] ?? '';
    $accepted = $_SERVER['HTTP_ACCEPT_ENCODING'] ?? '';
    function add(int $left, int $right, string $note): string {
        global $requestEncoding, $accepted;
        return "$requestEncoding|$accepted|" . ($left + $right) . '|' . strlen($note);
    }

    $soap = new SoapServer(null, ['uri' => 'urn:math']);
    $soap->addFunction('add');
    ob_start();
    $soap->handle();
    $xml = ob_get_clean();

    $responseEncoding = match ($mode) {
        'gzip', 'accept' => 'gzip',
        'alias' => 'x-gzip',
        'deflate' => 'deflate',
        'unsupported' => 'other',
        default => '',
    };
    $response = match ($responseEncoding) {
        'gzip', 'x-gzip' => gzencode($xml),
        'deflate' => gzcompress($xml),
        default => $xml,
    };
    if ($responseEncoding !== '') {
        header("Content-Encoding: $responseEncoding");
    }
    header('Content-Length: ' . strlen($response));
    echo $response;
    return;
}

$listener = stream_socket_server('tcp://127.0.0.1:0');
$address = stream_socket_get_name($listener, false);
fclose($listener);
$server = proc_open(
    [PHP_BINARY, '-n', '-S', $address, __FILE__],
    [1 => ['pipe', 'w'], 2 => ['pipe', 'w']],
    $pipes,
);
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
    $options = ['uri' => 'urn:math', 'trace' => true, 'connection_timeout' => 2];
    foreach ([
        'plain' => 0,
        'accept' => SOAP_COMPRESSION_ACCEPT,
        'gzip' => SOAP_COMPRESSION_ACCEPT | SOAP_COMPRESSION_GZIP | 6,
        'alias' => SOAP_COMPRESSION_GZIP | 1,
        'deflate' => SOAP_COMPRESSION_ACCEPT | SOAP_COMPRESSION_DEFLATE | 15,
        'unsupported' => 0,
    ] as $mode => $compression) {
        $client = new SoapClient(null, $options + [
            'location' => "http://$address/$mode",
            'compression' => $compression,
        ]);
        try {
            $note = $mode === 'gzip' ? str_repeat('order-note ', 4000) : '';
            var_dump($client->add(3, 4, $note));
            var_dump(str_contains($client->__getLastRequest(), '<ns1:add>'));
            var_dump(str_contains($client->__getLastResponse(), 'addResponse'));
        } catch (SoapFault $error) {
            echo $error->faultstring, "\n";
        }
    }
} finally {
    proc_terminate($server);
    foreach ($pipes as $pipe) {
        fclose($pipe);
    }
    proc_close($server);
}
