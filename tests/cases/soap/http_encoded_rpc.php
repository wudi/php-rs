<?php
// requires: soap

if (PHP_SAPI === 'cli-server') {
    function echoValues(array $values): array {
        return $values;
    }
    function invertFlag($value) {
        return $value === null ? null : ($value ? 0 : -2);
    }
    function sharedValues(): array {
        $value = (object)['label' => 'shared'];
        return [$value, $value];
    }
    if ($_SERVER['REQUEST_URI'] === '/refs') {
        $server = new SoapServer(null, ['uri' => 'urn:encoded', 'soap_version' => SOAP_1_2]);
        $server->addFunction('sharedValues');
    } else {
        $server = new SoapServer(getenv('SOAP_TEST_WSDL'), ['cache_wsdl' => WSDL_CACHE_NONE]);
        $server->addFunction(['echoValues', 'invertFlag']);
    }
    $server->handle();
    return;
}

$wsdl = tempnam(sys_get_temp_dir(), 'soap-encoded-wsdl');
file_put_contents($wsdl, <<<'XML'
<definitions xmlns="http://schemas.xmlsoap.org/wsdl/" xmlns:tns="urn:encoded"
             xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:wsdl="http://schemas.xmlsoap.org/wsdl/"
             xmlns:enc="http://schemas.xmlsoap.org/soap/encoding/"
             xmlns:s="http://schemas.xmlsoap.org/wsdl/soap/" targetNamespace="urn:encoded">
  <types><xsd:schema targetNamespace="urn:encoded">
    <xsd:import namespace="http://schemas.xmlsoap.org/soap/encoding/"/>
    <xsd:complexType name="Values"><xsd:complexContent><xsd:restriction base="enc:Array">
      <xsd:attribute ref="enc:arrayType" wsdl:arrayType="xsd:anyType[]"/>
    </xsd:restriction></xsd:complexContent></xsd:complexType>
  </xsd:schema></types>
  <message name="ValuesMessage"><part name="values" type="tns:Values"/></message>
  <message name="FlagMessage"><part name="flag" type="xsd:boolean"/></message>
  <portType name="EncodedPort">
    <operation name="echoValues"><input message="tns:ValuesMessage"/><output message="tns:ValuesMessage"/></operation>
    <operation name="invertFlag"><input message="tns:FlagMessage"/><output message="tns:FlagMessage"/></operation>
  </portType>
  <binding name="EncodedBinding" type="tns:EncodedPort">
    <s:binding style="rpc" transport="http://schemas.xmlsoap.org/soap/http"/>
    <operation name="echoValues"><s:operation soapAction="urn:echoValues"/>
      <input><s:body use="encoded" namespace="urn:encoded" encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"/></input>
      <output><s:body use="encoded" namespace="urn:encoded" encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"/></output>
    </operation>
    <operation name="invertFlag"><s:operation soapAction="urn:invertFlag"/>
      <input><s:body use="encoded" namespace="urn:encoded" encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"/></input>
      <output><s:body use="encoded" namespace="urn:encoded" encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"/></output>
    </operation>
  </binding>
  <service name="EncodedService"><port name="EncodedPort" binding="tns:EncodedBinding">
    <s:address location="http://127.0.0.1/"/>
  </port></service>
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

    $options = ['location' => "http://$address", 'uri' => 'urn:encoded',
        'cache_wsdl' => WSDL_CACHE_NONE, 'trace' => true, 'connection_timeout' => 2];
    $client = new SoapClient(null, $options);
    foreach ([[], [3, 4], [2, 'two', null]] as $values) {
        echo json_encode($client->echoValues($values), JSON_THROW_ON_ERROR), "\n";
        echo $client->__getLastRequest(), $client->__getLastResponse();
    }

    $client = new SoapClient($wsdl, $options);
    foreach (['false', '0', null] as $flag) {
        var_dump($client->invertFlag($flag));
        echo $client->__getLastRequest(), $client->__getLastResponse();
    }

    $options['location'] .= '/refs';
    $options['soap_version'] = SOAP_1_2;
    $client = new SoapClient(null, $options);
    [$first, $second] = $client->sharedValues();
    var_dump($first === $second, $first->label);
    echo $client->__getLastResponse();
} finally {
    proc_terminate($server);
    foreach ($pipes as $pipe) {
        fclose($pipe);
    }
    proc_close($server);
    unlink($wsdl);
}
