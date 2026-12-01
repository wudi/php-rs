<?php
// requires: soap

if (PHP_SAPI === 'cli-server') {
    function summarize(array $values): string {
        return json_encode($values, JSON_THROW_ON_ERROR);
    }

    $soap = new SoapServer(null, ['uri' => 'urn:items', 'soap_version' => SOAP_1_2]);
    $soap->addFunction('summarize');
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

    $envelope = '<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope"'
        . ' xmlns:enc="http://www.w3.org/2003/05/soap-encoding"'
        . ' xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"'
        . ' xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:app="urn:items">';
    foreach ([
        ['int', '*', '<i>7<!-- item -->0</i><i xsi:type="xsd:string"><![CDATA[tag]]></i><i/>'],
        ['int', '* 2', '<i>1</i><i>2</i><i>3</i><i>4</i>'],
        ['string', '1', '<i><name>tag</name></i>'],
        ['int', '2 *', '<i>1</i><i>2</i>'],
    ] as [$kind, $size, $items]) {
        $xml = $envelope . '<env:Body><app:summarize>'
            . "<values xsi:type=\"enc:Array\" enc:itemType=\"xsd:$kind\" enc:arraySize=\"$size\">$items</values>"
            . '</app:summarize></env:Body></env:Envelope>';
        $reply = file_get_contents("http://$address", false, stream_context_create(['http' => [
            'method' => 'POST',
            'header' => 'Content-Type: application/soap+xml',
            'content' => $xml,
            'ignore_errors' => true,
            'timeout' => 3,
        ]]));
        $status = explode(' ', http_get_last_response_headers()[0])[1];
        $tag = $status === '200' ? 'return' : '(?:env:)?Text';
        preg_match("~<$tag(?: [^>]*)?>(.*?)</$tag>~s", $reply, $match);
        echo $status, ' ', html_entity_decode($match[1] ?? '', ENT_XML1), "\n";
    }
} finally {
    proc_terminate($server);
    foreach ($pipes as $pipe) {
        fclose($pipe);
    }
    proc_close($server);
}
