<?php
// requires: soap

if (PHP_SAPI === 'cli-server') {
    $uri = $_SERVER['REQUEST_URI'];
    $legacy = str_starts_with($uri, '/legacy');
    $authorization = $_SERVER['HTTP_AUTHORIZATION'] ?? '';
    $nonce = 'fixture-nonce';
    $realm = 'fixture-realm';
    $qop = $legacy ? '' : ', qop="auth,auth-int", algorithm=MD5-sess';
    $challenge = "Digest realm=\"$realm\", nonce=\"$nonce\", opaque=\"opaque\"$qop";
    $fields = [];
    if (str_starts_with($authorization, 'Digest ')) {
        preg_match_all('/(\w+)=(?:"([^"]*)"|([^, ]+))/', $authorization, $pairs, PREG_SET_ORDER);
        foreach ($pairs as $pair) {
            $fields[$pair[1]] = $pair[3] ?? $pair[2];
        }
    }
    $nc = $fields['nc'] ?? '';
    $cnonce = $fields['cnonce'] ?? '';
    $password = $uri === '/bytes' ? "\xe9" : 'pass';
    $ha1 = md5("tester:$realm:$password");
    $ha2 = md5("POST:$uri");
    $response = $legacy ? md5("$ha1:$nonce:$ha2")
        : md5(md5("$ha1:$nonce:$cnonce") . ":$nonce:$nc:$cnonce:auth:$ha2");
    if (($fields['username'] ?? '') !== 'tester' || ($fields['uri'] ?? '') !== $uri
        || ($fields['opaque'] ?? '') !== 'opaque' || ($fields['nonce'] ?? '') !== $nonce
        || (!$legacy && (($fields['qop'] ?? '') !== 'auth' || ($fields['algorithm'] ?? '') !== 'MD5-sess'
            || !preg_match('/^[0-9a-f]{8}$/D', $cnonce)))
        || !hash_equals($response, $fields['response'] ?? '')
    ) {
        http_response_code(401);
        header("WWW-Authenticate: $challenge");
        header('Content-Length: 0');
        return;
    }
    header('Content-Type: text/xml');
    echo '<?xml version="1.0"?>'
        . '<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"'
        . ' xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xsd="http://www.w3.org/2001/XMLSchema">'
        . "<s:Body><pingResponse><return xsi:type=\"xsd:string\">$nc:$uri</return></pingResponse></s:Body></s:Envelope>";
    return;
}

$listener = stream_socket_server('tcp://127.0.0.1:0');
$address = stream_socket_get_name($listener, false);
fclose($listener);
$server = proc_open([PHP_BINARY, '-n', '-S', $address, __FILE__],
    [1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes);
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

    $options = ['uri' => 'urn:test', 'login' => 'tester', 'authentication' => SOAP_AUTHENTICATION_DIGEST,
        'connection_timeout' => 2];
    $client = new SoapClient(null, $options + ['password' => 'pass', 'location' => "http://$address/session"]);
    var_dump($client->ping());
    $client->__setLocation("http://$address/session?two");
    var_dump($client->ping());
    $legacy = new SoapClient(null, $options + ['password' => 'pass', 'location' => "http://$address/legacy"]);
    var_dump($legacy->ping());
    $bytes = new SoapClient(null, $options + ['password' => "\xe9", 'location' => "http://$address/bytes"]);
    var_dump($bytes->ping());
    $invalid = new SoapClient(null, $options + ['password' => 'wrong', 'location' => "http://$address/session"]);
    try {
        $invalid->ping();
    } catch (SoapFault $fault) {
        echo $fault->faultcode, ' ', $fault->faultstring, "\n";
    }
} finally {
    proc_terminate($server);
    foreach ($pipes as $pipe) {
        fclose($pipe);
    }
    proc_close($server);
}
