<?php
// requires: soap

class ParticleService {
    public function send(object $request): object {
        $request->parcel->observed = property_exists($request->parcel, 'tag')
            ? get_debug_type($request->parcel->tag)
            : 'missing';
        return $request;
    }
}

class ParticleLoopbackClient extends SoapClient {
    public function __construct(string $wsdl, private SoapServer $server, int $feature) {
        parent::__construct($wsdl, ['cache_wsdl' => WSDL_CACHE_NONE, 'trace' => true, 'features' => $feature]);
    }

    public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
        ob_start();
        $this->server->handle($request);
        return ob_get_clean();
    }
}

$wsdl = tempnam(sys_get_temp_dir(), 'soap-particle-');
file_put_contents($wsdl, <<<'WSDL'
<definitions xmlns="http://schemas.xmlsoap.org/wsdl/" xmlns:tns="urn:shipments" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:soap="http://schemas.xmlsoap.org/wsdl/soap/" targetNamespace="urn:shipments">
  <types><xsd:schema targetNamespace="urn:shipments" elementFormDefault="qualified">
    <xsd:element name="parcel">
      <xsd:complexType><xsd:sequence>
        <xsd:element name="description" type="xsd:string"/>
        <xsd:element name="quantity" type="xsd:int"/>
        <xsd:element name="tag" type="xsd:string" minOccurs="0" maxOccurs="unbounded" nillable="true"/>
        <xsd:element name="observed" type="xsd:string" minOccurs="0"/>
      </xsd:sequence></xsd:complexType>
    </xsd:element>
    <xsd:group name="ShipmentDetails">
      <xsd:sequence>
        <xsd:element ref="tns:parcel"/>
        <xsd:choice>
          <xsd:sequence>
            <xsd:element name="tracking" type="xsd:string"/>
            <xsd:element name="carrier" type="xsd:string" minOccurs="0"/>
          </xsd:sequence>
          <xsd:element name="pickup" type="xsd:string"/>
        </xsd:choice>
      </xsd:sequence>
    </xsd:group>
    <xsd:complexType name="Shipment"><xsd:group ref="tns:ShipmentDetails"/></xsd:complexType>
    <xsd:element name="sendRequest" type="tns:Shipment"/>
    <xsd:element name="sendResponse" type="tns:Shipment"/>
  </xsd:schema></types>
  <message name="SendInput"><part name="parameters" element="tns:sendRequest"/></message>
  <message name="SendOutput"><part name="parameters" element="tns:sendResponse"/></message>
  <portType name="ShipmentPort"><operation name="send"><input message="tns:SendInput"/><output message="tns:SendOutput"/></operation></portType>
  <binding name="ShipmentBinding" type="tns:ShipmentPort"><soap:binding style="document" transport="http://schemas.xmlsoap.org/soap/http"/><operation name="send"><soap:operation soapAction="urn:shipments#send"/><input><soap:body use="literal"/></input><output><soap:body use="literal"/></output></operation></binding>
  <service name="ShipmentService"><port name="ShipmentPort" binding="tns:ShipmentBinding"><soap:address location="http://localhost/shipments"/></port></service>
</definitions>
WSDL
);
try {
    foreach ([0, SOAP_SINGLE_ELEMENT_ARRAYS] as $serverFeature) {
        foreach ([0, SOAP_SINGLE_ELEMENT_ARRAYS] as $clientFeature) {
            $server = new SoapServer($wsdl, ['cache_wsdl' => WSDL_CACHE_NONE, 'features' => $serverFeature]);
            $server->setObject(new ParticleService());
            $client = new ParticleLoopbackClient($wsdl, $server, $clientFeature);
            foreach ([[], ['tag' => 'fragile'], ['tag' => ['fragile', 'cold']], ['tag' => null]] as $tags) {
                $parcel = ['description' => 'Tools & parts', 'quantity' => 3] + $tags;
                $result = $client->send(['parcel' => $parcel, 'pickup' => 'Depot 12'])->parcel;
                echo json_encode([
                    $serverFeature, $clientFeature, $result->observed,
                    property_exists($result, 'tag') ? get_debug_type($result->tag) : 'missing',
                    $result->tag ?? null,
                ], JSON_THROW_ON_ERROR), "\n";
            }
        }
    }
} finally {
    unlink($wsdl);
}
