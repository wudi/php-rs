<?php
// requires: soap

$wsdl = tempnam(sys_get_temp_dir(), 'soapvar-wsdl-');
file_put_contents($wsdl, <<<'WSDL'
<definitions xmlns="http://schemas.xmlsoap.org/wsdl/" xmlns:tns="urn:soapvar-oracle" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:soap="http://schemas.xmlsoap.org/wsdl/soap/" targetNamespace="urn:soapvar-oracle">
  <types><xsd:schema targetNamespace="urn:soapvar-oracle" elementFormDefault="qualified">
    <xsd:element name="submit"><xsd:complexType><xsd:sequence>
      <xsd:element name="declaredField" type="xsd:string"/>
      <xsd:element name="declaredNumber" type="xsd:int"/>
    </xsd:sequence></xsd:complexType></xsd:element>
  </xsd:schema></types>
  <message name="SubmitIn"><part name="parameters" element="tns:submit"/></message>
  <message name="SubmitOut"><part name="result" type="xsd:string"/></message>
  <message name="RpcIn"><part name="designatedParam" type="xsd:string"/></message>
  <portType name="OraclePort"><operation name="submit"><input message="tns:SubmitIn"/><output message="tns:SubmitOut"/></operation><operation name="typedSubmit"><input message="tns:RpcIn"/><output message="tns:SubmitOut"/></operation></portType>
  <binding name="OracleBinding" type="tns:OraclePort"><soap:binding style="document" transport="http://schemas.xmlsoap.org/soap/http"/><operation name="submit"><soap:operation soapAction="urn:soapvar-oracle#submit"/><input><soap:body use="literal"/></input><output><soap:body use="literal"/></output></operation><operation name="typedSubmit"><soap:operation soapAction="urn:soapvar-oracle#typedSubmit"/><input><soap:body use="literal" namespace="urn:rpc"/></input><output><soap:body use="literal"/></output></operation></binding>
  <service name="OracleService"><port name="OraclePort" binding="tns:OracleBinding"><soap:address location="http://example.invalid/soapvar"/></port></service>
</definitions>
WSDL
);

class CaptureClient extends SoapClient {
    public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
        echo "REQUEST\n", $request, "\nEND\n";
        return '<?xml version="1.0"?><env:Envelope xmlns:env="http://schemas.xmlsoap.org/soap/envelope/"><env:Body><submitResponse xmlns="urn:soapvar-oracle"><result>ok</result></submitResponse></env:Body></env:Envelope>';
    }
}

try {
    $client = new CaptureClient($wsdl, ['cache_wsdl' => WSDL_CACHE_NONE]);
    $cases = [
        'plain-wsdl-names' => ['declaredField' => 'alpha', 'declaredNumber' => 7],
        'explicit-node-and-type' => [
            'declaredField' => new SoapVar('alpha', XSD_STRING, 'CustomType', 'urn:custom', 'explicitNode', 'urn:custom-node'),
            'declaredNumber' => new SoapVar(7, XSD_INT, 'CustomInt', 'urn:custom', 'explicitNumber', 'urn:custom-node'),
        ],
        'explicit-node-only' => [
            'declaredField' => new SoapVar('alpha', XSD_STRING, null, null, 'renamedField', 'urn:renamed'),
            'declaredNumber' => new SoapVar(7, XSD_INT),
        ],
    ];
    foreach ($cases as $name => $args) {
        echo "CASE $name\n";
        $client->submit($args);
    }
    echo "CASE explicit-document-part\n";
    $client->typedSubmit(new SoapVar('alpha', XSD_STRING, 'CustomType', 'urn:custom', 'explicitParam', 'urn:custom-node'));
    echo "CASE declared-document-part\n";
    $client->typedSubmit('alpha');
} finally {
    unlink($wsdl);
}
