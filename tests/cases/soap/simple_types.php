<?php
// requires: soap

final class SimpleTypesService {
    public function inspect(object $request): object {
        return $request;
    }

    public function rootSimple(string $value): string {
        return $value;
    }

    public function archiveChunk(string $data): string {
        return $data;
    }
}

final class SimpleTypesLoopbackClient extends SoapClient {
    public function __construct(string $wsdl, private SoapServer $server) {
        parent::__construct($wsdl, [
            'cache_wsdl' => WSDL_CACHE_NONE,
            'location' => 'loopback',
            'trace' => true,
        ]);
    }

    public function __doRequest(
        string $request,
        string $location,
        string $action,
        int $version,
        bool $oneWay = false,
        ?string $uriParserClass = null,
    ): string {
        ob_start();
        $this->server->handle($request);
        return ob_get_clean();
    }
}

$wsdl = tempnam(sys_get_temp_dir(), 'soap-simple-');
file_put_contents($wsdl, <<<'WSDL'
<definitions xmlns="http://schemas.xmlsoap.org/wsdl/" xmlns:tns="urn:simple-types" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:soap="http://schemas.xmlsoap.org/wsdl/soap/" targetNamespace="urn:simple-types">
  <types><xsd:schema targetNamespace="urn:simple-types" elementFormDefault="qualified">
    <xsd:simpleType name="BaseSmallInt"><xsd:restriction base="xsd:int"><xsd:minInclusive value="-10"/><xsd:maxInclusive value="10"/></xsd:restriction></xsd:simpleType>
    <xsd:simpleType name="NarrowSmallInt"><xsd:restriction base="tns:BaseSmallInt"><xsd:minInclusive value="-3"/><xsd:maxInclusive value="7"/></xsd:restriction></xsd:simpleType>
    <xsd:simpleType name="RestrictedIntList"><xsd:list itemType="tns:NarrowSmallInt"/></xsd:simpleType>
    <xsd:simpleType name="IntOrWord"><xsd:union memberTypes="xsd:int xsd:string"/></xsd:simpleType>
    <xsd:complexType name="Inspection"><xsd:sequence>
      <xsd:element name="restricted" type="tns:NarrowSmallInt"/>
      <xsd:element name="numbers" type="tns:RestrictedIntList"/>
      <xsd:element name="choice" type="tns:IntOrWord"/>
    </xsd:sequence></xsd:complexType>
    <xsd:element name="inspectRequest" type="tns:Inspection"/>
    <xsd:element name="inspectResponse" type="tns:Inspection"/>
    <xsd:element name="rootSimple"><xsd:simpleType><xsd:restriction base="xsd:string"><xsd:minLength value="1"/><xsd:maxLength value="12"/></xsd:restriction></xsd:simpleType></xsd:element>
    <xsd:simpleType name="ArchiveChunk"><xsd:restriction base="xsd:base64Binary"/></xsd:simpleType>
    <xsd:element name="archiveChunk" type="tns:ArchiveChunk"/>
  </xsd:schema></types>
  <message name="InspectIn"><part name="parameters" element="tns:inspectRequest"/></message>
  <message name="InspectOut"><part name="parameters" element="tns:inspectResponse"/></message>
  <message name="RootIn"><part name="parameters" element="tns:rootSimple"/></message>
  <message name="RootOut"><part name="parameters" element="tns:rootSimple"/></message>
  <message name="Chunk"><part name="parameters" element="tns:archiveChunk"/></message>
  <portType name="SimpleTypesPort">
    <operation name="inspect"><input message="tns:InspectIn"/><output message="tns:InspectOut"/></operation>
    <operation name="rootSimple"><input message="tns:RootIn"/><output message="tns:RootOut"/></operation>
    <operation name="archiveChunk"><input message="tns:Chunk"/><output message="tns:Chunk"/></operation>
  </portType>
  <binding name="SimpleTypesBinding" type="tns:SimpleTypesPort"><soap:binding style="document" transport="http://schemas.xmlsoap.org/soap/http"/>
    <operation name="inspect"><soap:operation soapAction="urn:simple-types#inspect"/><input><soap:body use="literal"/></input><output><soap:body use="literal"/></output></operation>
    <operation name="rootSimple"><soap:operation soapAction="urn:simple-types#rootSimple"/><input><soap:body use="literal"/></input><output><soap:body use="literal"/></output></operation>
    <operation name="archiveChunk"><soap:operation soapAction="urn:simple-types#archiveChunk"/><input><soap:body use="literal"/></input><output><soap:body use="literal"/></output></operation>
  </binding>
  <service name="SimpleTypesService"><port name="SimpleTypesPort" binding="tns:SimpleTypesBinding"><soap:address location="http://localhost/simple-types"/></port></service>
</definitions>
WSDL
);

try {
    $server = new SoapServer($wsdl, ['cache_wsdl' => WSDL_CACHE_NONE]);
    $server->setObject(new SimpleTypesService());
    $client = new SimpleTypesLoopbackClient($wsdl, $server);
    var_export($client->__getTypes());
    echo "\n";

    foreach ([
        ['restricted' => 4.8, 'numbers' => [1, '2.5', -2.1], 'choice' => 7],
        ['restricted' => -2.1, 'numbers' => '7', 'choice' => ['two', 'words']],
        ['restricted' => 0, 'numbers' => [], 'choice' => 'empty'],
    ] as $input) {
        $result = $client->inspect($input);
        echo json_encode([
            'values' => [$result->restricted, $result->numbers, $result->choice],
            'types' => [get_debug_type($result->restricted), get_debug_type($result->numbers), get_debug_type($result->choice)],
        ], JSON_THROW_ON_ERROR), "\n";
        echo $client->__getLastRequest(), "\n";
    }

    $root = $client->rootSimple('anonymous');
    echo json_encode(['root' => $root, 'type' => get_debug_type($root)], JSON_THROW_ON_ERROR), "\n";
    echo $client->__getLastRequest(), "\n";
    echo bin2hex($client->archiveChunk("A\x00\xFF")), "\n";
    echo $client->__getLastRequest(), "\n";
} finally {
    unlink($wsdl);
}
