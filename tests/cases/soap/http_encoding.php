<?php
// requires: soap

$options = ['uri' => 'urn:text', 'encoding' => 'ISO-8859-1', 'soap_version' => SOAP_1_2, 'trace' => true];

if (PHP_SAPI === 'cli-server') {
    if ($_SERVER['REQUEST_URI'] === '/actor-cdata') {
        header('Content-Type: text/xml; charset=utf-8');
        echo '<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><s:Fault>'
            . '<faultcode>s:Server</faultcode><faultstring>Actor fault</faultstring>'
            . "<faultactor><![CDATA[urn:\xc3\x84]]></faultactor></s:Fault></s:Body></s:Envelope>";
        return;
    }
    if ($_SERVER['REQUEST_URI'] === '/cdata') {
        header('Content-Type: application/soap+xml; charset=utf-8');
        echo '<?xml version="1.0" encoding="UTF-8"?>'
            . '<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope">'
            . "<env:Body><rawTextResponse><return><![CDATA[\xc3\x84]]></return></rawTextResponse></env:Body></env:Envelope>";
        return;
    }
    function checkText(string $value): string {
        return $value . '|' . bin2hex($value);
    }
    function reportFault(): void {
        throw new SoapFault('Server', "problem: \xc4", "urn:\xc4");
    }
    if ($_SERVER['REQUEST_URI'] === '/actor') {
        $options['soap_version'] = SOAP_1_1;
    }
    $soap = new SoapServer(null, $options);
    $soap->addFunction(['checkText', 'reportFault']);
    $soap->handle();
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

    $client = new SoapClient(null, $options + ['location' => "http://$address"]);
    $result = $client->checkText("\xc4/\xe9/\x80");
    var_dump(bin2hex($result));
    foreach ([$client->__getLastRequest(), $client->__getLastResponse()] as $xml) {
        var_dump(str_contains($xml, 'encoding="UTF-8"'), str_contains($xml, "\xc3\x84/\xc3\xa9/\xc2\x80"));
    }

    try {
        $client->reportFault();
    } catch (SoapFault $fault) {
        var_dump(bin2hex($fault->faultstring));
        var_dump(str_contains($client->__getLastResponse(), "problem: \xc3\x84"));
    }
    $client->__setLocation("http://$address/cdata");
    var_dump(bin2hex($client->rawText()));
    $client->__setLocation("http://$address");
    var_dump(bin2hex($client->checkText(new SoapVar("\xc4", XSD_STRING))));

    $actor = new SoapClient(null, ['soap_version' => SOAP_1_1, 'location' => "http://$address/actor"] + $options);
    foreach (['actor', 'actor-cdata'] as $route) {
        $actor->__setLocation("http://$address/$route");
        try {
            $actor->reportFault();
        } catch (SoapFault $fault) {
            var_dump(bin2hex($fault->faultactor));
            var_dump(str_contains($actor->__getLastResponse(), "urn:\xc3\x84"));
        }
    }
} finally {
    proc_terminate($server);
    foreach ($pipes as $pipe) {
        fclose($pipe);
    }
    proc_close($server);
}
