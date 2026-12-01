<?php
// requires: soap

class AttributeService {
    public function echoItem(object $item): object { return $item; }
}

class AttributeLoopbackClient extends SoapClient {
    public function __construct(string $wsdl, private SoapServer $server) {
        parent::__construct($wsdl, ['cache_wsdl' => WSDL_CACHE_NONE, 'trace' => true]);
    }
    public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
        ob_start();
        $this->server->handle($request);
        return ob_get_clean();
    }
}

$wsdl = tempnam(sys_get_temp_dir(), 'soap-attrs-');
file_put_contents($wsdl, <<<'WSDL'
<?xml version="1.0" encoding="UTF-8"?>
<definitions xmlns="http://schemas.xmlsoap.org/wsdl/" xmlns:tns="urn:attrs" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:soap="http://schemas.xmlsoap.org/wsdl/soap/" targetNamespace="urn:attrs">
  <types><xsd:schema targetNamespace="urn:attrs" elementFormDefault="qualified">
    <xsd:complexType name="AttributeItem"><xsd:simpleContent><xsd:extension base="xsd:string"><xsd:attribute name="code" type="xsd:string" use="required"/><xsd:attribute name="quantity" type="xsd:int" use="required"/></xsd:extension></xsd:simpleContent></xsd:complexType>
    <xsd:element name="echoItemRequest" type="tns:AttributeItem"/><xsd:element name="echoItemResponse" type="tns:AttributeItem"/>
  </xsd:schema></types>
  <message name="EchoItemInput"><part name="parameters" element="tns:echoItemRequest"/></message><message name="EchoItemOutput"><part name="parameters" element="tns:echoItemResponse"/></message>
  <portType name="AttributePort"><operation name="echoItem"><input message="tns:EchoItemInput"/><output message="tns:EchoItemOutput"/></operation></portType>
  <binding name="AttributeBinding" type="tns:AttributePort"><soap:binding style="document" transport="http://schemas.xmlsoap.org/soap/http"/><operation name="echoItem"><soap:operation soapAction="urn:attrs#echoItem"/><input><soap:body use="literal"/></input><output><soap:body use="literal"/></output></operation></binding>
  <service name="AttributeService"><port name="AttributePort" binding="tns:AttributeBinding"><soap:address location="http://localhost/attrs"/></port></service>
</definitions>
WSDL
);
try {
    $server = new SoapServer($wsdl, ['cache_wsdl' => WSDL_CACHE_NONE]);
    $server->setObject(new AttributeService());
    $client = new AttributeLoopbackClient($wsdl, $server);
    echo implode("\n", $client->__getTypes()), "\n";
    $result = $client->echoItem(['_' => 'payload', 'code' => 'A&B', 'quantity' => 7]);
    var_dump($result);
    echo $client->__getLastRequest(), $client->__getLastResponse();
} finally {
    unlink($wsdl);
}
