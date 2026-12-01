<?php
// requires: soap

class ParticleService {
    public function send(object $request): object {
        return $request;
    }
}

class ParticleLoopbackClient extends SoapClient {
    public function __construct(string $wsdl, private SoapServer $server) {
        parent::__construct($wsdl, ['cache_wsdl' => WSDL_CACHE_NONE, 'trace' => true]);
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
    $server = new SoapServer($wsdl, ['cache_wsdl' => WSDL_CACHE_NONE]);
    $server->setObject(new ParticleService());
    $client = new ParticleLoopbackClient($wsdl, $server);
    $parcel = ['description' => 'Tools & parts', 'quantity' => 3];
    foreach ([
        ['pickup' => 'ignored', 'parcel' => $parcel, 'tracking' => 'TRK-7', 'carrier' => 'Mail'],
        ['pickup' => 'Depot 12', 'parcel' => $parcel],
        ['parcel' => $parcel, 'tracking' => 'TRK-8', 'carrier' => null],
        ['parcel' => $parcel, 'pickup' => null],
    ] as $value) {
        $result = $client->send($value);
        var_dump($result->parcel->description, $result->parcel->quantity, $result->tracking ?? null, $result->pickup ?? null);
        echo $client->__getLastRequest();
    }
} finally {
    unlink($wsdl);
}
