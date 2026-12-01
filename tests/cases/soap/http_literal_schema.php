<?php
// requires: soap

if (PHP_SAPI === 'cli-server') {
    function inspectRecord($record) {
        return json_encode($record, JSON_THROW_ON_ERROR);
    }
    function reflectNumbers(array $values): array {
        return array_reverse($values);
    }
    $server = new SoapServer(getenv('SOAP_TEST_WSDL'), ['cache_wsdl' => WSDL_CACHE_NONE]);
    $server->addFunction(['inspectRecord', 'reflectNumbers']);
    $server->handle();
    return;
}

$wsdl = tempnam(sys_get_temp_dir(), 'soap-literal-wsdl');
file_put_contents($wsdl, <<<'XML'
<definitions xmlns="http://schemas.xmlsoap.org/wsdl/"
             xmlns:wsdl="http://schemas.xmlsoap.org/wsdl/"
             xmlns:tns="urn:literal" xmlns:xsd="http://www.w3.org/2001/XMLSchema"
             xmlns:enc="http://schemas.xmlsoap.org/soap/encoding/"
             xmlns:enc12="http://www.w3.org/2003/05/soap-encoding"
             xmlns:s="http://schemas.xmlsoap.org/wsdl/soap/" targetNamespace="urn:literal">
  <types>
    <xsd:schema targetNamespace="urn:literal" elementFormDefault="qualified">
      <xsd:import namespace="http://schemas.xmlsoap.org/soap/encoding/"/>
      <xsd:import namespace="http://www.w3.org/2003/05/soap-encoding"/>
      <xsd:complexType name="Matrix"><xsd:complexContent><xsd:restriction base="enc12:Array">
        <xsd:attribute ref="enc12:itemType" wsdl:itemType="xsd:int"/>
        <xsd:attribute ref="enc12:arraySize" wsdl:arraySize="* 2"/>
      </xsd:restriction></xsd:complexContent></xsd:complexType>
      <xsd:complexType name="Record"><xsd:sequence>
        <xsd:element name="code" type="xsd:int"/>
        <xsd:element name="zone" type="xsd:string" form="unqualified"/>
        <xsd:element name="matrix" type="tns:Matrix"/>
      </xsd:sequence></xsd:complexType>
      <xsd:element name="numbers"><xsd:complexType><xsd:complexContent>
        <xsd:restriction base="enc:Array">
          <xsd:attribute ref="enc:arrayType" wsdl:arrayType="xsd:int[]"/>
        </xsd:restriction>
      </xsd:complexContent></xsd:complexType></xsd:element>
    </xsd:schema>
  </types>
  <message name="RecordInput"><part name="record" type="tns:Record"/></message>
  <message name="RecordOutput"><part name="return" type="xsd:string"/></message>
  <message name="Numbers"><part name="values" element="tns:numbers"/></message>
  <portType name="LiteralPort">
    <operation name="inspectRecord"><input message="tns:RecordInput"/><output message="tns:RecordOutput"/></operation>
    <operation name="reflectNumbers"><input message="tns:Numbers"/><output message="tns:Numbers"/></operation>
  </portType>
  <binding name="LiteralBinding" type="tns:LiteralPort">
    <s:binding style="rpc" transport="http://schemas.xmlsoap.org/soap/http"/>
    <operation name="inspectRecord"><s:operation soapAction="urn:inspectRecord"/>
      <input><s:body use="literal" namespace="urn:literal"/></input>
      <output><s:body use="literal" namespace="urn:literal"/></output>
    </operation>
    <operation name="reflectNumbers"><s:operation soapAction="urn:reflectNumbers" style="document"/>
      <input><s:body use="literal"/></input>
      <output><s:body use="literal"/></output>
    </operation>
  </binding>
  <service name="LiteralService"><port name="LiteralPort" binding="tns:LiteralBinding">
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

    $client = new SoapClient($wsdl, [
        'location' => "http://$address", 'cache_wsdl' => WSDL_CACHE_NONE,
        'trace' => true, 'connection_timeout' => 2,
    ]);
    echo $client->inspectRecord((object)[
        'code' => 41.75, 'zone' => 'west', 'matrix' => [[1.5, 2.5], [3.5, 4.5]],
    ]), "\n";
    echo $client->__getLastRequest();
    var_dump($client->reflectNumbers([7, 8.9, 9]));
    echo $client->__getLastRequest(), $client->__getLastResponse();
    var_dump($client->reflectNumbers([]));
} finally {
    proc_terminate($server);
    foreach ($pipes as $pipe) {
        fclose($pipe);
    }
    proc_close($server);
    unlink($wsdl);
}
