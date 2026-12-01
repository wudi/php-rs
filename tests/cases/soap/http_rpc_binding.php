<?php
// requires: soap

if (PHP_SAPI === 'cli-server') {
    function pair($first, $second = 'default'): string {
        return json_encode([$first, $second], JSON_THROW_ON_ERROR);
    }
    function transcode(string $payload): string {
        return $payload;
    }
    function transcodeDoc(string $payload): string {
        return $payload;
    }
    $server = new SoapServer(getenv('SOAP_TEST_WSDL'), ['soap_version' => SOAP_1_2, 'cache_wsdl' => WSDL_CACHE_NONE]);
    $server->addFunction(['pair', 'transcode', 'transcodeDoc']);
    $server->handle();
    return;
}

$wsdl = tempnam(sys_get_temp_dir(), 'soap-rpc-wsdl');
file_put_contents($wsdl, <<<'XML'
<definitions xmlns="http://schemas.xmlsoap.org/wsdl/" xmlns:tns="urn:rpc"
             xmlns:xsd="http://www.w3.org/2001/XMLSchema"
             xmlns:s="http://schemas.xmlsoap.org/wsdl/soap12/" targetNamespace="urn:rpc">
  <message name="Pair"><part name="first" type="xsd:string"/><part name="second" type="xsd:string"/></message>
  <message name="Result"><part name="return" type="xsd:string"/></message>
  <message name="Base64"><part name="payload" type="xsd:base64Binary"/></message>
  <message name="Hex"><part name="return" type="xsd:hexBinary"/></message>
  <portType name="RpcPort">
    <operation name="pair" parameterOrder="second first"><input message="tns:Pair"/><output message="tns:Result"/></operation>
    <operation name="transcode"><input message="tns:Base64"/><output message="tns:Hex"/></operation>
    <operation name="transcodeDoc"><input message="tns:Base64"/><output message="tns:Hex"/></operation>
  </portType>
  <binding name="RpcBinding" type="tns:RpcPort">
    <s:binding style="rpc" transport="http://schemas.xmlsoap.org/soap/http"/>
    <operation name="pair"><s:operation soapAction="urn:pair"/>
      <input><s:body use="encoded" namespace="urn:rpc" encodingStyle="http://www.w3.org/2003/05/soap-encoding"/></input>
      <output><s:body use="encoded" namespace="urn:rpc" encodingStyle="http://www.w3.org/2003/05/soap-encoding"/></output>
    </operation>
    <operation name="transcode"><s:operation soapAction="urn:transcode"/>
      <input><s:body use="encoded" namespace="urn:rpc" encodingStyle="http://www.w3.org/2003/05/soap-encoding"/></input>
      <output><s:body use="encoded" namespace="urn:rpc" encodingStyle="http://www.w3.org/2003/05/soap-encoding"/></output>
    </operation>
    <operation name="transcodeDoc"><s:operation soapAction="urn:transcodeDoc" style="document"/>
      <input><s:body use="literal"/></input>
      <output><s:body use="literal"/></output>
    </operation>
  </binding>
  <service name="RpcService"><port name="RpcPort" binding="tns:RpcBinding"><s:address location="http://127.0.0.1/"/></port></service>
</definitions>
XML);

$listener = stream_socket_server('tcp://127.0.0.1:0');
$address = stream_socket_get_name($listener, false);
fclose($listener);
$server = proc_open([PHP_BINARY, '-n', '-S', $address, __FILE__],
    [1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes, null, ['SOAP_TEST_WSDL' => $wsdl]);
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

    foreach ([
        '<second>B</second><first>A</first>',
        '<second>B</second>',
        '<left>A</left>',
        '<left>A</left><right>B</right>',
        '<left>A</left><right>B</right><other>C</other>',
    ] as $parameters) {
        $xml = '<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:t="urn:rpc">'
            . '<env:Body><t:pair env:encodingStyle="http://www.w3.org/2003/05/soap-encoding">'
            . $parameters . '</t:pair></env:Body></env:Envelope>';
        $reply = file_get_contents("http://$address", false, stream_context_create(['http' => [
            'method' => 'POST', 'header' => 'Content-Type: application/soap+xml',
            'content' => $xml, 'ignore_errors' => true, 'timeout' => 3,
        ]]));
        $status = explode(' ', http_get_last_response_headers()[0])[1];
        $tag = $status === '200' ? 'return' : '(?:env:)?Text';
        preg_match("~<$tag(?: [^>]*)?>(.*?)</$tag>~s", $reply, $match);
        echo $status, ' ', html_entity_decode($match[1] ?? '', ENT_XML1), "\n";
    }

    foreach (['', ' xsi:type="xsd:string"'] as $override) {
        $xml = '<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:t="urn:rpc"'
            . ' xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xsd="http://www.w3.org/2001/XMLSchema">'
            . '<env:Body><t:transcode env:encodingStyle="http://www.w3.org/2003/05/soap-encoding">'
            . "<payload$override>QQD/</payload></t:transcode></env:Body></env:Envelope>";
        $reply = file_get_contents("http://$address", false, stream_context_create(['http' => [
            'method' => 'POST', 'header' => 'Content-Type: application/soap+xml',
            'content' => $xml, 'timeout' => 3,
        ]]));
        preg_match('~<return[^>]*>(.*?)</return>~s', $reply, $match);
        echo $match[1] ?? '', "\n";
    }

    $client = new SoapClient($wsdl, [
        'location' => "http://$address", 'soap_version' => SOAP_1_2, 'cache_wsdl' => WSDL_CACHE_NONE,
        'trace' => true, 'connection_timeout' => 2,
    ]);
    $payload = "A\x00\xff";
    var_dump(bin2hex($client->transcode($payload)));
    var_dump(str_contains($client->__getLastRequest(), base64_encode($payload)));
    var_dump(str_contains($client->__getLastResponse(), '4100FF'));
    var_dump(bin2hex($client->transcodeDoc($payload)));
    class ImplicitResponseType extends SoapClient {
        public function __doRequest($request, $location, $action, $version, $oneWay = false, $uriParserClass = null): ?string {
            $response = parent::__doRequest($request, $location, $action, $version, $oneWay, $uriParserClass);
            return str_replace(' xsi:type="xsd:hexBinary"', '', $response);
        }
    }
    $implicit = new ImplicitResponseType($wsdl, [
        'location' => "http://$address", 'soap_version' => SOAP_1_2, 'cache_wsdl' => WSDL_CACHE_NONE,
    ]);
    var_dump(bin2hex($implicit->transcode($payload)));
} finally {
    proc_terminate($server);
    foreach ($pipes as $pipe) {
        fclose($pipe);
    }
    proc_close($server);
    unlink($wsdl);
}
