<?php
// requires: soap

class ClassmapRequest {
    public static int $constructed = 0;
    public function __construct() { self::$constructed++; }
    public ClassmapPayload $payload;
}

class ClassmapPayload {
    public static int $constructed = 0;
    public function __construct() { self::$constructed++; }
    public string $message;
    public int $count;
}

class ClassmapResponse {
    public static int $constructed = 0;
    public function __construct() { self::$constructed++; }
    public string $message;
    public int $count;
}

class ClassmapService {
    public function echoPayload(ClassmapRequest $request): ClassmapResponse {
        $response = new ClassmapResponse();
        $response->message = $request instanceof ClassmapRequest && $request->payload instanceof ClassmapPayload
            ? $request->payload->message : 'BAD';
        $response->count = $request->payload->count;
        return $response;
    }
}

class ClassmapLoopbackClient extends SoapClient {
    public function __construct(string $wsdl, private SoapServer $server) {
        parent::__construct($wsdl, [
            'cache_wsdl' => WSDL_CACHE_NONE,
            'classmap' => [
                'ClassmapRequest' => ClassmapRequest::class,
                'ClassmapPayload' => ClassmapPayload::class,
                'ClassmapResponse' => ClassmapResponse::class,
            ],
        ]);
    }

    public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
        ob_start();
        $this->server->handle($request);
        return ob_get_clean();
    }
}

$wsdl = tempnam(sys_get_temp_dir(), 'soap-classmap-');
file_put_contents($wsdl, <<<'WSDL'
<?xml version="1.0" encoding="UTF-8"?>
<definitions xmlns="http://schemas.xmlsoap.org/wsdl/" xmlns:tns="urn:classmap" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:soap="http://schemas.xmlsoap.org/wsdl/soap/" targetNamespace="urn:classmap">
  <types><xsd:schema targetNamespace="urn:classmap" elementFormDefault="qualified">
    <xsd:complexType name="ClassmapPayload"><xsd:sequence><xsd:element name="message" type="xsd:string"/><xsd:element name="count" type="xsd:int"/></xsd:sequence></xsd:complexType>
    <xsd:complexType name="ClassmapRequest"><xsd:sequence><xsd:element name="payload" type="tns:ClassmapPayload"/></xsd:sequence></xsd:complexType>
    <xsd:complexType name="ClassmapResponse"><xsd:sequence><xsd:element name="message" type="xsd:string"/><xsd:element name="count" type="xsd:int"/></xsd:sequence></xsd:complexType>
    <xsd:element name="echoPayloadRequest" type="tns:ClassmapRequest"/><xsd:element name="echoPayloadResponse" type="tns:ClassmapResponse"/>
  </xsd:schema></types>
  <message name="EchoPayloadInput"><part name="parameters" element="tns:echoPayloadRequest"/></message><message name="EchoPayloadOutput"><part name="parameters" element="tns:echoPayloadResponse"/></message>
  <portType name="ClassmapPort"><operation name="echoPayload"><input message="tns:EchoPayloadInput"/><output message="tns:EchoPayloadOutput"/></operation></portType>
  <binding name="ClassmapBinding" type="tns:ClassmapPort"><soap:binding style="document" transport="http://schemas.xmlsoap.org/soap/http"/><operation name="echoPayload"><soap:operation soapAction="urn:classmap#echoPayload"/><input><soap:body use="literal"/></input><output><soap:body use="literal"/></output></operation></binding>
  <service name="ClassmapService"><port name="ClassmapPort" binding="tns:ClassmapBinding"><soap:address location="http://localhost/classmap"/></port></service>
</definitions>
WSDL
);

$classmap = [
    'ClassmapRequest' => ClassmapRequest::class,
    'ClassmapPayload' => ClassmapPayload::class,
    'ClassmapResponse' => ClassmapResponse::class,
];
try {
    $server = new SoapServer($wsdl, ['cache_wsdl' => WSDL_CACHE_NONE, 'classmap' => $classmap]);
    $server->setObject(new ClassmapService());
    $client = new ClassmapLoopbackClient($wsdl, $server);
    $result = $client->echoPayload(['payload' => ['message' => 'A&B', 'count' => 7]]);

    echo get_class($result), '/', $result->message, '/', $result->count, "\n";
    echo ClassmapRequest::$constructed, '/', ClassmapPayload::$constructed, '/', ClassmapResponse::$constructed, "\n";
} finally {
    unlink($wsdl);
}

class NonWsdlClassmapService {
    public function classify(mixed $value): string {
        return get_debug_type($value);
    }
}

$server = new SoapServer(null, ['uri' => 'urn:classmap', 'classmap' => $classmap]);
$server->setObject(new NonWsdlClassmapService());
$request = '<env:Envelope xmlns:env="http://schemas.xmlsoap.org/soap/envelope/"'
    . ' xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:app="urn:classmap">'
    . '<env:Body><app:classify><value xsi:type="app:ClassmapResponse">%s</value>'
    . '</app:classify></env:Body></env:Envelope>';
foreach (['<message>A&amp;B</message>' => 'stdClass', '' => 'string'] as $content => $type) {
    ob_start();
    $server->handle(sprintf($request, $content));
    var_dump(str_contains(ob_get_clean(), ">$type</return>"));
}
