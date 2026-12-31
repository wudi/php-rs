#[cfg(feature = "ext-soap")]
#[test]
fn classmap() {
    super::Case::new("soap/classmap.php", r#"<?php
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
"#)
        .check(b"ClassmapResponse/A&B/7\n0/0/1\nbool(true)\nbool(true)\n", 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn encoded_matrix() {
    super::Case::new("soap/encoded_matrix.php", r#"<?php
// requires: soap

$dir = sys_get_temp_dir() . '/soap-matrix-' . bin2hex(random_bytes(4));
mkdir($dir);
$cleanup = static function () use ($dir): void {
    foreach (glob($dir . '/*') as $file) @unlink($file);
    @rmdir($dir);
};
register_shutdown_function($cleanup);

$wsdl11 = <<<'WSDL'
<?xml version="1.0"?>
<definitions xmlns="http://schemas.xmlsoap.org/wsdl/" xmlns:tns="urn:matrix" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:soap="http://schemas.xmlsoap.org/wsdl/soap/" xmlns:enc="http://schemas.xmlsoap.org/soap/encoding/" targetNamespace="urn:matrix">
 <types><xsd:schema targetNamespace="urn:matrix" xmlns:wsdl="http://schemas.xmlsoap.org/wsdl/"><xsd:complexType name="Matrix"><xsd:complexContent><xsd:restriction base="enc:Array"><xsd:attribute ref="enc:arrayType" wsdl:arrayType="xsd:int[,]"/></xsd:restriction></xsd:complexContent></xsd:complexType></xsd:schema></types>
 <message name="MRequest"><part name="matrix" type="tns:Matrix"/></message><message name="MResponse"><part name="matrix" type="tns:Matrix"/></message>
 <portType name="MatrixPort"><operation name="Matrix"><input message="tns:MRequest"/><output message="tns:MResponse"/></operation></portType>
 <binding name="MatrixBinding" type="tns:MatrixPort"><soap:binding style="rpc" transport="http://schemas.xmlsoap.org/soap/http"/><operation name="Matrix"><soap:operation soapAction="urn:matrix#matrix"/><input><soap:body namespace="urn:matrix" use="encoded" encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"/></input><output><soap:body namespace="urn:matrix" use="encoded" encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"/></output></operation></binding>
 <service name="MatrixService"><port name="MatrixPort" binding="tns:MatrixBinding"><soap:address location="loopback"/></port></service>
</definitions>
WSDL;
$wsdl12 = str_replace('http://schemas.xmlsoap.org/soap/encoding/', 'http://www.w3.org/2003/05/soap-encoding', str_replace('http://schemas.xmlsoap.org/wsdl/soap/', 'http://schemas.xmlsoap.org/wsdl/soap12/', $wsdl11));
$wsdl12 = str_replace('ref="enc:arrayType" wsdl:arrayType="xsd:int[,]"', 'ref="enc:itemType" wsdl:itemType="xsd:int"/><xsd:attribute ref="enc:arraySize" wsdl:arraySize="2 3"', $wsdl12);
file_put_contents($dir . '/m11.wsdl', $wsdl11);
file_put_contents($dir . '/m12.wsdl', $wsdl12);

class MatrixService {
    public function Matrix(?array $matrix): ?array {
        if ($matrix === null) {
            return null;
        }
        if (count($matrix) !== 2 || count($matrix[0] ?? []) !== 3 || count($matrix[1] ?? []) !== 3 || $matrix[0][0] !== 7 || $matrix[1][0] !== 40) {
            throw new RuntimeException('matrix shape/type mismatch ' . var_export($matrix, true));
        }
        $matrix[1][1] += 100;
        return $matrix;
    }
}
class LoopbackMatrixClient extends SoapClient {
    public string $serverWsdl;
    public int $serverFeatures = 0;
    public function __doRequest(string $request, string $location, string $action, int $version, bool $one_way = false, ?string $uriParserClass = null): ?string {
        $server = new SoapServer($this->serverWsdl, [
            'cache_wsdl' => WSDL_CACHE_NONE,
            'features' => $this->serverFeatures,
        ]);
        $server->setObject(new MatrixService());
        ob_start();
        $server->handle($request);
        return ob_get_clean();
    }
}

foreach ([1 => 'm11.wsdl', 2 => 'm12.wsdl'] as $version => $file) {
    $client = new LoopbackMatrixClient($dir . '/' . $file, ['cache_wsdl' => WSDL_CACHE_NONE, 'soap_version' => $version === 1 ? SOAP_1_1 : SOAP_1_2, 'trace' => true]);
    $client->serverWsdl = $dir . '/' . $file;
    $needle = $version === 1 ? 'SOAP-ENC:arrayType="xsd:int[2,3]"' : 'enc:itemType="xsd:int" enc:arraySize="2 3"';
    foreach ([[40, 41, 42], [40, 41]] as $lastRow) {
        $result = $client->Matrix([[7, 8, 9], $lastRow]);
        echo json_encode(['v' => $version, 'matrix' => $result, 'wire' => str_contains($client->__getLastRequest(), $needle)], JSON_THROW_ON_ERROR), "\n";
    }
    $client = new LoopbackMatrixClient($dir . '/' . $file, [
        'cache_wsdl' => WSDL_CACHE_NONE,
        'soap_version' => $version,
        'trace' => true,
        'features' => SOAP_USE_XSI_ARRAY_TYPE,
    ]);
    $client->serverWsdl = $dir . '/' . $file;
    $client->serverFeatures = SOAP_USE_XSI_ARRAY_TYPE;
    foreach ([[[7, 8, 9], [40, 41, 42]], null] as $matrix) {
        var_dump($client->Matrix($matrix));
        echo $client->__getLastRequest(), $client->__getLastResponse();
    }
}

class SparseInventoryClient extends SoapClient {
    public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
        return <<<'XML'
<env:Envelope xmlns:env="http://schemas.xmlsoap.org/soap/envelope/" xmlns:enc="http://schemas.xmlsoap.org/soap/encoding/" xmlns:xsd="http://www.w3.org/2001/XMLSchema">
  <env:Body>
    <InventoryResponse>
      <return enc:arrayType="xsd:int[2,4]" enc:offset="[0,2]">
        <item>7</item>
        <item>8</item>
        <item enc:position="[1,1]">9</item>
        <item>10</item>
        <item enc:position="[0,0]">11</item>
      </return>
    </InventoryResponse>
  </env:Body>
</env:Envelope>
XML;
    }
}
$inventory = new SparseInventoryClient(null, ['location' => 'loopback', 'uri' => 'urn:matrix']);
echo json_encode($inventory->Inventory(), JSON_THROW_ON_ERROR), "\n";
"#)
        .check(r#"{"v":1,"matrix":[[7,8,9],[40,141,42]],"wire":true}
{"v":1,"matrix":[[7,8,9],[40,141,null]],"wire":true}
array(2) {
  [0]=>
  array(3) {
    [0]=>
    int(7)
    [1]=>
    int(8)
    [2]=>
    int(9)
  }
  [1]=>
  array(3) {
    [0]=>
    int(40)
    [1]=>
    int(141)
    [2]=>
    int(42)
  }
}
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:matrix" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:Matrix><matrix SOAP-ENC:arrayType="xsd:int[2,3]" xsi:type="SOAP-ENC:Array"><item xsi:type="xsd:int">7</item><item xsi:type="xsd:int">8</item><item xsi:type="xsd:int">9</item><item xsi:type="xsd:int">40</item><item xsi:type="xsd:int">41</item><item xsi:type="xsd:int">42</item></matrix></ns1:Matrix></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:matrix" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:MatrixResponse><matrix SOAP-ENC:arrayType="xsd:int[2,3]" xsi:type="SOAP-ENC:Array"><item xsi:type="xsd:int">7</item><item xsi:type="xsd:int">8</item><item xsi:type="xsd:int">9</item><item xsi:type="xsd:int">40</item><item xsi:type="xsd:int">141</item><item xsi:type="xsd:int">42</item></matrix></ns1:MatrixResponse></SOAP-ENV:Body></SOAP-ENV:Envelope>
NULL
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:matrix" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" xmlns:xsd="http://www.w3.org/2001/XMLSchema" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:Matrix><matrix xsi:nil="true" xsi:type="SOAP-ENC:Array"/></ns1:Matrix></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:matrix" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" xmlns:xsd="http://www.w3.org/2001/XMLSchema" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:MatrixResponse><matrix xsi:nil="true" xsi:type="SOAP-ENC:Array"/></ns1:MatrixResponse></SOAP-ENV:Body></SOAP-ENV:Envelope>
{"v":2,"matrix":[[7,8,9],[40,141,42]],"wire":true}
{"v":2,"matrix":[[7,8,9],[40,141,null]],"wire":true}
array(2) {
  [0]=>
  array(3) {
    [0]=>
    int(7)
    [1]=>
    int(8)
    [2]=>
    int(9)
  }
  [1]=>
  array(3) {
    [0]=>
    int(40)
    [1]=>
    int(141)
    [2]=>
    int(42)
  }
}
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:ns1="urn:matrix" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:enc="http://www.w3.org/2003/05/soap-encoding" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><env:Body><ns1:Matrix env:encodingStyle="http://www.w3.org/2003/05/soap-encoding"><matrix enc:itemType="xsd:int" enc:arraySize="2 3" xsi:type="enc:Array"><item xsi:type="xsd:int">7</item><item xsi:type="xsd:int">8</item><item xsi:type="xsd:int">9</item><item xsi:type="xsd:int">40</item><item xsi:type="xsd:int">41</item><item xsi:type="xsd:int">42</item></matrix></ns1:Matrix></env:Body></env:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:ns1="urn:matrix" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:enc="http://www.w3.org/2003/05/soap-encoding" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><env:Body xmlns:rpc="http://www.w3.org/2003/05/soap-rpc"><ns1:MatrixResponse env:encodingStyle="http://www.w3.org/2003/05/soap-encoding"><rpc:result>matrix</rpc:result><matrix enc:itemType="xsd:int" enc:arraySize="2 3" xsi:type="enc:Array"><item xsi:type="xsd:int">7</item><item xsi:type="xsd:int">8</item><item xsi:type="xsd:int">9</item><item xsi:type="xsd:int">40</item><item xsi:type="xsd:int">141</item><item xsi:type="xsd:int">42</item></matrix></ns1:MatrixResponse></env:Body></env:Envelope>
NULL
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:ns1="urn:matrix" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:enc="http://www.w3.org/2003/05/soap-encoding" xmlns:xsd="http://www.w3.org/2001/XMLSchema"><env:Body><ns1:Matrix env:encodingStyle="http://www.w3.org/2003/05/soap-encoding"><matrix xsi:nil="true" xsi:type="enc:Array"/></ns1:Matrix></env:Body></env:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:ns1="urn:matrix" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:enc="http://www.w3.org/2003/05/soap-encoding" xmlns:xsd="http://www.w3.org/2001/XMLSchema"><env:Body xmlns:rpc="http://www.w3.org/2003/05/soap-rpc"><ns1:MatrixResponse env:encodingStyle="http://www.w3.org/2003/05/soap-encoding"><rpc:result>matrix</rpc:result><matrix xsi:nil="true" xsi:type="enc:Array"/></ns1:MatrixResponse></env:Body></env:Envelope>
[{"2":7,"3":8,"0":11},{"1":9,"2":10}]
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn fault_detail() {
    super::Case::new("soap/fault_detail.php", r#"<?php
// requires: soap

final class GenericFaultService {
    public function failNull(): void {
        throw new SoapFault('Client', 'null detail', 'urn:actor:null', null);
    }

    public function failScalar(): void {
        throw new SoapFault('Client', 'scalar detail', 'urn:actor:scalar', 'plain-detail');
    }

    public function failMap(): void {
        throw new SoapFault('Server', 'map detail', 'urn:actor:map', [
            'reason' => 'invalid',
            'count' => 3,
            'nested' => ['ok' => true],
        ]);
    }

    public function failList(): void {
        throw new SoapFault('Server', 'list detail', null, ['first', 'second']);
    }

    public function failObject(): void {
        throw new SoapFault('Server', 'object detail', null, (object) [
            'retryAfter' => 3,
            'line' => (object) ['sku' => 'SKU-9'],
        ], null, null, 'fr');
    }

    public function failRaw(): void {
        throw new SoapFault('Server', 'raw detail', 'urn:actor:raw', '<m:raw xmlns:m="urn:detail"><m:code>42</m:code></m:raw>');
    }
}

final class GenericFaultLoopbackClient extends SoapClient {
    public function __construct(private SoapServer $server, int $version) {
        parent::__construct(null, [
            'location' => 'http://localhost/generic-fault',
            'uri' => 'urn:generic-fault',
            'soap_version' => $version,
            'exceptions' => true,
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

$server = new SoapServer(null, ['uri' => 'urn:generic-fault']);
$server->setObject(new GenericFaultService());

foreach ([SOAP_1_1, SOAP_1_2] as $version) {
    foreach (['failNull', 'failScalar', 'failMap', 'failList', 'failObject', 'failRaw'] as $method) {
        $client = new GenericFaultLoopbackClient($server, $version);
        try {
            $client->{$method}();
            echo json_encode(['version' => $version, 'method' => $method, 'unexpected' => true], JSON_THROW_ON_ERROR), "\n";
        } catch (SoapFault $fault) {
            echo json_encode([
                'version' => $version,
                'method' => $method,
                'code' => $fault->faultcode,
                'string' => $fault->faultstring,
                'actor' => $fault->faultactor,
                'detail_type' => get_debug_type($fault->detail),
                'detail' => $fault->detail,
                'header' => $fault->headerfault,
                'request_has_body' => str_contains($client->__getLastRequest(), 'Body'),
                'response_has_fault' => str_contains($client->__getLastResponse(), 'Fault'),
            ], JSON_THROW_ON_ERROR), "\n";
            echo $client->__getLastResponse(), "\n";
        }
    }
}
"#)
        .check(r#"{"version":1,"method":"failNull","code":"SOAP-ENV:Client","string":"null detail","actor":"urn:actor:null","detail_type":"null","detail":null,"header":null,"request_has_body":true,"response_has_fault":true}
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/"><SOAP-ENV:Body><SOAP-ENV:Fault><faultcode>SOAP-ENV:Client</faultcode><faultstring>null detail</faultstring><faultactor>urn:actor:null</faultactor></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>

{"version":1,"method":"failScalar","code":"SOAP-ENV:Client","string":"scalar detail","actor":"urn:actor:scalar","detail_type":"string","detail":"plain-detail","header":null,"request_has_body":true,"response_has_fault":true}
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/"><SOAP-ENV:Body><SOAP-ENV:Fault><faultcode>SOAP-ENV:Client</faultcode><faultstring>scalar detail</faultstring><faultactor>urn:actor:scalar</faultactor><detail>plain-detail</detail></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>

{"version":1,"method":"failMap","code":"SOAP-ENV:Server","string":"map detail","actor":"urn:actor:map","detail_type":"stdClass","detail":{"item":[{"key":"reason","value":"invalid"},{"key":"count","value":"3"},{"key":"nested","value":{"item":{"key":"ok","value":"true"}}}]},"header":null,"request_has_body":true,"response_has_fault":true}
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/"><SOAP-ENV:Body><SOAP-ENV:Fault><faultcode>SOAP-ENV:Server</faultcode><faultstring>map detail</faultstring><faultactor>urn:actor:map</faultactor><detail><item><key>reason</key><value>invalid</value></item><item><key>count</key><value>3</value></item><item><key>nested</key><value><item><key>ok</key><value>true</value></item></value></item></detail></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>

{"version":1,"method":"failList","code":"SOAP-ENV:Server","string":"list detail","actor":null,"detail_type":"stdClass","detail":{"string":["first","second"]},"header":null,"request_has_body":true,"response_has_fault":true}
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:xsd="http://www.w3.org/2001/XMLSchema"><SOAP-ENV:Body><SOAP-ENV:Fault><faultcode>SOAP-ENV:Server</faultcode><faultstring>list detail</faultstring><detail><xsd:string>first</xsd:string><xsd:string>second</xsd:string></detail></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>

{"version":1,"method":"failObject","code":"SOAP-ENV:Server","string":"object detail","actor":null,"detail_type":"stdClass","detail":{"retryAfter":"3","line":{"sku":"SKU-9"}},"header":null,"request_has_body":true,"response_has_fault":true}
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/"><SOAP-ENV:Body><SOAP-ENV:Fault><faultcode>SOAP-ENV:Server</faultcode><faultstring>object detail</faultstring><detail><retryAfter>3</retryAfter><line><sku>SKU-9</sku></line></detail></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>

{"version":1,"method":"failRaw","code":"SOAP-ENV:Server","string":"raw detail","actor":"urn:actor:raw","detail_type":"string","detail":"<m:raw xmlns:m=\"urn:detail\"><m:code>42<\/m:code><\/m:raw>","header":null,"request_has_body":true,"response_has_fault":true}
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/"><SOAP-ENV:Body><SOAP-ENV:Fault><faultcode>SOAP-ENV:Server</faultcode><faultstring>raw detail</faultstring><faultactor>urn:actor:raw</faultactor><detail>&lt;m:raw xmlns:m="urn:detail"&gt;&lt;m:code&gt;42&lt;/m:code&gt;&lt;/m:raw&gt;</detail></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>

{"version":2,"method":"failNull","code":"env:Sender","string":"null detail","actor":null,"detail_type":"null","detail":null,"header":null,"request_has_body":true,"response_has_fault":true}
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope"><env:Body><env:Fault><env:Code><env:Value>env:Sender</env:Value></env:Code><env:Reason><env:Text xml:lang="en">null detail</env:Text></env:Reason></env:Fault></env:Body></env:Envelope>

{"version":2,"method":"failScalar","code":"env:Sender","string":"scalar detail","actor":null,"detail_type":"string","detail":"plain-detail","header":null,"request_has_body":true,"response_has_fault":true}
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope"><env:Body><env:Fault><env:Code><env:Value>env:Sender</env:Value></env:Code><env:Reason><env:Text xml:lang="en">scalar detail</env:Text></env:Reason><env:Detail>plain-detail</env:Detail></env:Fault></env:Body></env:Envelope>

{"version":2,"method":"failMap","code":"env:Receiver","string":"map detail","actor":null,"detail_type":"stdClass","detail":{"item":[{"key":"reason","value":"invalid"},{"key":"count","value":"3"},{"key":"nested","value":{"item":{"key":"ok","value":"true"}}}]},"header":null,"request_has_body":true,"response_has_fault":true}
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope"><env:Body><env:Fault><env:Code><env:Value>env:Receiver</env:Value></env:Code><env:Reason><env:Text xml:lang="en">map detail</env:Text></env:Reason><env:Detail><item><key>reason</key><value>invalid</value></item><item><key>count</key><value>3</value></item><item><key>nested</key><value><item><key>ok</key><value>true</value></item></value></item></env:Detail></env:Fault></env:Body></env:Envelope>

{"version":2,"method":"failList","code":"env:Receiver","string":"list detail","actor":null,"detail_type":"stdClass","detail":{"string":["first","second"]},"header":null,"request_has_body":true,"response_has_fault":true}
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:xsd="http://www.w3.org/2001/XMLSchema"><env:Body><env:Fault><env:Code><env:Value>env:Receiver</env:Value></env:Code><env:Reason><env:Text xml:lang="en">list detail</env:Text></env:Reason><env:Detail><xsd:string>first</xsd:string><xsd:string>second</xsd:string></env:Detail></env:Fault></env:Body></env:Envelope>

{"version":2,"method":"failObject","code":"env:Receiver","string":"object detail","actor":null,"detail_type":"stdClass","detail":{"retryAfter":"3","line":{"sku":"SKU-9"}},"header":null,"request_has_body":true,"response_has_fault":true}
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope"><env:Body><env:Fault><env:Code><env:Value>env:Receiver</env:Value></env:Code><env:Reason><env:Text xml:lang="en">object detail</env:Text></env:Reason><env:Detail><retryAfter>3</retryAfter><line><sku>SKU-9</sku></line></env:Detail></env:Fault></env:Body></env:Envelope>

{"version":2,"method":"failRaw","code":"env:Receiver","string":"raw detail","actor":null,"detail_type":"string","detail":"<m:raw xmlns:m=\"urn:detail\"><m:code>42<\/m:code><\/m:raw>","header":null,"request_has_body":true,"response_has_fault":true}
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope"><env:Body><env:Fault><env:Code><env:Value>env:Receiver</env:Value></env:Code><env:Reason><env:Text xml:lang="en">raw detail</env:Text></env:Reason><env:Detail>&lt;m:raw xmlns:m="urn:detail"&gt;&lt;m:code&gt;42&lt;/m:code&gt;&lt;/m:raw&gt;</env:Detail></env:Fault></env:Body></env:Envelope>

"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn http_array_items() {
    super::Case::new("soap/http_array_items.php", r#"<?php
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
"#)
        .with_script()
        .check(r#"200 [70,"tag",null]
200 [[1,2],[3,4]]
500 SOAP-ERROR: Encoding: Violation of encoding rules
500 SOAP-ERROR: Encoding: '*' may only be first arraySize value in list
"#.as_bytes(), 0);
}

#[cfg(all(feature = "ext-soap", feature = "ext-zlib"))]
#[test]
fn http_compression() {
    super::Case::new(
        "soap/http_compression.php",
        r#"<?php
// requires: soap zlib

if (PHP_SAPI === 'cli-server') {
    $mode = trim($_SERVER['REQUEST_URI'], '/');
    $requestEncoding = $_SERVER['HTTP_CONTENT_ENCODING'] ?? '';
    $accepted = $_SERVER['HTTP_ACCEPT_ENCODING'] ?? '';
    function add(int $left, int $right, string $note): string {
        global $requestEncoding, $accepted;
        return "$requestEncoding|$accepted|" . ($left + $right) . '|' . strlen($note);
    }

    $soap = new SoapServer(null, ['uri' => 'urn:math']);
    $soap->addFunction('add');
    ob_start();
    $soap->handle();
    $xml = ob_get_clean();

    $responseEncoding = match ($mode) {
        'gzip', 'accept' => 'gzip',
        'alias' => 'x-gzip',
        'deflate' => 'deflate',
        'unsupported' => 'other',
        default => '',
    };
    $response = match ($responseEncoding) {
        'gzip', 'x-gzip' => gzencode($xml),
        'deflate' => gzcompress($xml),
        default => $xml,
    };
    if ($responseEncoding !== '') {
        header("Content-Encoding: $responseEncoding");
    }
    header('Content-Length: ' . strlen($response));
    echo $response;
    return;
}

$listener = stream_socket_server('tcp://127.0.0.1:0');
$address = stream_socket_get_name($listener, false);
fclose($listener);
$server = proc_open(
    [PHP_BINARY, '-n', '-S', $address, __FILE__],
    [1 => ['pipe', 'w'], 2 => ['pipe', 'w']],
    $pipes,
);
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
    $options = ['uri' => 'urn:math', 'trace' => true, 'connection_timeout' => 2];
    foreach ([
        'plain' => 0,
        'accept' => SOAP_COMPRESSION_ACCEPT,
        'gzip' => SOAP_COMPRESSION_ACCEPT | SOAP_COMPRESSION_GZIP | 6,
        'alias' => SOAP_COMPRESSION_GZIP | 1,
        'deflate' => SOAP_COMPRESSION_ACCEPT | SOAP_COMPRESSION_DEFLATE | 15,
        'unsupported' => 0,
    ] as $mode => $compression) {
        $client = new SoapClient(null, $options + [
            'location' => "http://$address/$mode",
            'compression' => $compression,
        ]);
        try {
            $note = $mode === 'gzip' ? str_repeat('order-note ', 4000) : '';
            var_dump($client->add(3, 4, $note));
            var_dump(str_contains($client->__getLastRequest(), '<ns1:add>'));
            var_dump(str_contains($client->__getLastResponse(), 'addResponse'));
        } catch (SoapFault $error) {
            echo $error->faultstring, "\n";
        }
    }
} finally {
    proc_terminate($server);
    foreach ($pipes as $pipe) {
        fclose($pipe);
    }
    proc_close($server);
}
"#,
    )
    .with_script()
    .check(
        r#"string(5) "||7|0"
bool(true)
bool(true)
string(18) "|gzip, deflate|7|0"
bool(true)
bool(true)
string(26) "gzip|gzip, deflate|7|44000"
bool(true)
bool(true)
string(9) "gzip||7|0"
bool(true)
bool(true)
string(25) "deflate|gzip, deflate|7|0"
bool(true)
bool(true)
Unknown Content-Encoding
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-soap")]
#[test]
fn http_digest() {
    super::Case::new("soap/http_digest.php", r#"<?php
// requires: soap

if (PHP_SAPI === 'cli-server') {
    $uri = $_SERVER['REQUEST_URI'];
    $legacy = str_starts_with($uri, '/legacy');
    $authorization = $_SERVER['HTTP_AUTHORIZATION'] ?? '';
    $nonce = 'fixture-nonce';
    $realm = 'fixture-realm';
    $qop = $legacy ? '' : ', qop="auth,auth-int", algorithm=MD5-sess';
    $challenge = "Digest realm=\"$realm\", nonce=\"$nonce\", opaque=\"opaque\"$qop";
    $fields = [];
    if (str_starts_with($authorization, 'Digest ')) {
        preg_match_all('/(\w+)=(?:"([^"]*)"|([^, ]+))/', $authorization, $pairs, PREG_SET_ORDER);
        foreach ($pairs as $pair) {
            $fields[$pair[1]] = $pair[3] ?? $pair[2];
        }
    }
    $nc = $fields['nc'] ?? '';
    $cnonce = $fields['cnonce'] ?? '';
    $password = $uri === '/bytes' ? "\xe9" : 'pass';
    $ha1 = md5("tester:$realm:$password");
    $ha2 = md5("POST:$uri");
    $response = $legacy ? md5("$ha1:$nonce:$ha2")
        : md5(md5("$ha1:$nonce:$cnonce") . ":$nonce:$nc:$cnonce:auth:$ha2");
    if (($fields['username'] ?? '') !== 'tester' || ($fields['uri'] ?? '') !== $uri
        || ($fields['opaque'] ?? '') !== 'opaque' || ($fields['nonce'] ?? '') !== $nonce
        || (!$legacy && (($fields['qop'] ?? '') !== 'auth' || ($fields['algorithm'] ?? '') !== 'MD5-sess'
            || !preg_match('/^[0-9a-f]{8}$/D', $cnonce)))
        || !hash_equals($response, $fields['response'] ?? '')
    ) {
        http_response_code(401);
        header("WWW-Authenticate: $challenge");
        header('Content-Length: 0');
        return;
    }
    header('Content-Type: text/xml');
    echo '<?xml version="1.0"?>'
        . '<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"'
        . ' xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xsd="http://www.w3.org/2001/XMLSchema">'
        . "<s:Body><pingResponse><return xsi:type=\"xsd:string\">$nc:$uri</return></pingResponse></s:Body></s:Envelope>";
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

    $options = ['uri' => 'urn:test', 'login' => 'tester', 'authentication' => SOAP_AUTHENTICATION_DIGEST,
        'connection_timeout' => 2];
    $client = new SoapClient(null, $options + ['password' => 'pass', 'location' => "http://$address/session"]);
    var_dump($client->ping());
    $client->__setLocation("http://$address/session?two");
    var_dump($client->ping());
    $legacy = new SoapClient(null, $options + ['password' => 'pass', 'location' => "http://$address/legacy"]);
    var_dump($legacy->ping());
    $bytes = new SoapClient(null, $options + ['password' => "\xe9", 'location' => "http://$address/bytes"]);
    var_dump($bytes->ping());
    $invalid = new SoapClient(null, $options + ['password' => 'wrong', 'location' => "http://$address/session"]);
    try {
        $invalid->ping();
    } catch (SoapFault $fault) {
        echo $fault->faultcode, ' ', $fault->faultstring, "\n";
    }
} finally {
    proc_terminate($server);
    foreach ($pipes as $pipe) {
        fclose($pipe);
    }
    proc_close($server);
}
"#)
        .with_script()
        .check(r#"string(17) "00000001:/session"
string(21) "00000002:/session?two"
string(8) ":/legacy"
string(15) "00000001:/bytes"
HTTP Unauthorized
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn http_encoded_rpc() {
    super::Case::new("soap/http_encoded_rpc.php", r#"<?php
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
"#)
        .with_script()
        .check(r##"[]
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:encoded" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:echoValues><param0 SOAP-ENC:arrayType="xsd:ur-type[0]" xsi:type="SOAP-ENC:Array"/></ns1:echoValues></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:encoded" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:echoValuesResponse><values SOAP-ENC:arrayType="xsd:ur-type[0]" xsi:type="ns1:Values"/></ns1:echoValuesResponse></SOAP-ENV:Body></SOAP-ENV:Envelope>
[3,4]
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:encoded" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:echoValues><param0 SOAP-ENC:arrayType="xsd:int[2]" xsi:type="SOAP-ENC:Array"><item xsi:type="xsd:int">3</item><item xsi:type="xsd:int">4</item></param0></ns1:echoValues></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:encoded" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:echoValuesResponse><values SOAP-ENC:arrayType="xsd:ur-type[2]" xsi:type="ns1:Values"><item xsi:type="xsd:int">3</item><item xsi:type="xsd:int">4</item></values></ns1:echoValuesResponse></SOAP-ENV:Body></SOAP-ENV:Envelope>
[2,"two",null]
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:encoded" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:echoValues><param0 SOAP-ENC:arrayType="xsd:ur-type[3]" xsi:type="SOAP-ENC:Array"><item xsi:type="xsd:int">2</item><item xsi:type="xsd:string">two</item><item xsi:nil="true"/></param0></ns1:echoValues></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:encoded" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:echoValuesResponse><values SOAP-ENC:arrayType="xsd:ur-type[3]" xsi:type="ns1:Values"><item xsi:type="xsd:int">2</item><item xsi:type="xsd:string">two</item><item xsi:nil="true"/></values></ns1:echoValuesResponse></SOAP-ENV:Body></SOAP-ENV:Envelope>
bool(false)
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:encoded" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:invertFlag><flag xsi:type="xsd:boolean">true</flag></ns1:invertFlag></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:encoded" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:invertFlagResponse><flag xsi:type="xsd:boolean">false</flag></ns1:invertFlagResponse></SOAP-ENV:Body></SOAP-ENV:Envelope>
bool(true)
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:encoded" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:invertFlag><flag xsi:type="xsd:boolean">false</flag></ns1:invertFlag></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:encoded" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:invertFlagResponse><flag xsi:type="xsd:boolean">true</flag></ns1:invertFlagResponse></SOAP-ENV:Body></SOAP-ENV:Envelope>
NULL
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:encoded" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:invertFlag><flag xsi:nil="true"/></ns1:invertFlag></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:encoded" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:invertFlagResponse><flag xsi:nil="true"/></ns1:invertFlagResponse></SOAP-ENV:Body></SOAP-ENV:Envelope>
bool(true)
string(6) "shared"
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:ns1="urn:encoded" xmlns:enc="http://www.w3.org/2003/05/soap-encoding" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance"><env:Body xmlns:rpc="http://www.w3.org/2003/05/soap-rpc"><ns1:sharedValuesResponse env:encodingStyle="http://www.w3.org/2003/05/soap-encoding"><rpc:result>return</rpc:result><return enc:itemType="enc:Struct" enc:arraySize="2" xsi:type="enc:Array"><item xsi:type="enc:Struct" enc:id="ref1"><label xsi:type="xsd:string">shared</label></item><item enc:ref="#ref1"/></return></ns1:sharedValuesResponse></env:Body></env:Envelope>
"##.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn http_encoding() {
    super::Case::new("soap/http_encoding.php", r#"<?php
// requires: soap

$options = ['uri' => 'urn:text', 'encoding' => 'ISO-8859-1', 'soap_version' => SOAP_1_2, 'trace' => true];

if (PHP_SAPI === 'cli-server') {
    if ($_SERVER['REQUEST_URI'] === '/actor-cdata') {
        header('Content-Type: text/xml; charset=utf-8');
        echo '<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"><s:Body><s:Fault>'
            . '<faultcode>s:Server</faultcode><faultstring>Actor fault</faultstring>'
            . "<faultactor><![CDATA[urn:\xc3\x84]]></faultactor></s:Fault></s:Body></s:Envelope>";
        return;
    }
    if ($_SERVER['REQUEST_URI'] === '/cdata') {
        header('Content-Type: application/soap+xml; charset=utf-8');
        echo '<?xml version="1.0" encoding="UTF-8"?>'
            . '<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope">'
            . "<env:Body><rawTextResponse><return><![CDATA[\xc3\x84]]></return></rawTextResponse></env:Body></env:Envelope>";
        return;
    }
    function checkText(string $value): string {
        return $value . '|' . bin2hex($value);
    }
    function reportFault(): void {
        throw new SoapFault('Server', "problem: \xc4", "urn:\xc4");
    }
    if ($_SERVER['REQUEST_URI'] === '/actor') {
        $options['soap_version'] = SOAP_1_1;
    }
    $soap = new SoapServer(null, $options);
    $soap->addFunction(['checkText', 'reportFault']);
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

    $client = new SoapClient(null, $options + ['location' => "http://$address"]);
    $result = $client->checkText("\xc4/\xe9/\x80");
    var_dump(bin2hex($result));
    foreach ([$client->__getLastRequest(), $client->__getLastResponse()] as $xml) {
        var_dump(str_contains($xml, 'encoding="UTF-8"'), str_contains($xml, "\xc3\x84/\xc3\xa9/\xc2\x80"));
    }

    try {
        $client->reportFault();
    } catch (SoapFault $fault) {
        var_dump(bin2hex($fault->faultstring));
        var_dump(str_contains($client->__getLastResponse(), "problem: \xc3\x84"));
    }
    $client->__setLocation("http://$address/cdata");
    var_dump(bin2hex($client->rawText()));
    $client->__setLocation("http://$address");
    var_dump(bin2hex($client->checkText(new SoapVar("\xc4", XSD_STRING))));

    $actor = new SoapClient(null, ['soap_version' => SOAP_1_1, 'location' => "http://$address/actor"] + $options);
    foreach (['actor', 'actor-cdata'] as $route) {
        $actor->__setLocation("http://$address/$route");
        try {
            $actor->reportFault();
        } catch (SoapFault $fault) {
            var_dump(bin2hex($fault->faultactor));
            var_dump(str_contains($actor->__getLastResponse(), "urn:\xc3\x84"));
        }
    }
} finally {
    proc_terminate($server);
    foreach ($pipes as $pipe) {
        fclose($pipe);
    }
    proc_close($server);
}
"#)
        .with_script()
        .check(r#"string(32) "c42fe92f807c63343266653932663830"
bool(true)
bool(true)
bool(true)
bool(true)
string(20) "70726f626c656d3a20c4"
bool(true)
string(4) "c384"
string(8) "c47c6334"
string(10) "75726e3ac4"
bool(true)
string(12) "75726e3ac384"
bool(true)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn http_header_fault() {
    super::Case::new("soap/http_header_fault.php", r#"<?php
// requires: soap

if (PHP_SAPI === 'cli-server') {
    class HeaderService {
        function emptyBody(): void {}

        function check(string $value): SoapHeader|SoapFault {
            if ($value === 'ok') {
                return new SoapHeader('urn:headers', 'accepted', 'ready');
            }
            return new SoapFault('Client', 'Invalid header', null, null, null,
                new SoapHeader('urn:headers', 'checkFault', 'Use a supported value'));
        }
    }

    $server = new SoapServer(getenv('SOAP_TEST_WSDL'), [
        'soap_version' => SOAP_1_2, 'cache_wsdl' => WSDL_CACHE_NONE,
    ]);
    $server->setClass(HeaderService::class);
    if ($_SERVER['REQUEST_URI'] === '/explicit') {
        $server->handle(file_get_contents('php://input'));
    } else {
        $server->handle();
    }
    return;
}

$wsdl = tempnam(sys_get_temp_dir(), 'soap-header-wsdl');
file_put_contents($wsdl, <<<'XML'
<definitions xmlns="http://schemas.xmlsoap.org/wsdl/" xmlns:tns="urn:headers"
             xmlns:xsd="http://www.w3.org/2001/XMLSchema"
             xmlns:s="http://schemas.xmlsoap.org/wsdl/soap12/" targetNamespace="urn:headers">
  <types><xsd:schema targetNamespace="urn:headers">
    <xsd:element name="check" type="xsd:string"/>
    <xsd:element name="accepted" type="xsd:string"/>
    <xsd:element name="checkFault" type="xsd:string"/>
  </xsd:schema></types>
  <message name="Empty"/>
  <message name="Check"><part name="check" element="tns:check"/></message>
  <message name="Accepted"><part name="accepted" element="tns:accepted"/></message>
  <message name="CheckFault"><part name="checkFault" element="tns:checkFault"/></message>
  <portType name="HeaderPort"><operation name="emptyBody">
    <input message="tns:Empty"/><output message="tns:Empty"/>
  </operation></portType>
  <binding name="HeaderBinding" type="tns:HeaderPort">
    <s:binding style="document" transport="http://schemas.xmlsoap.org/soap/http"/>
    <operation name="emptyBody"><s:operation soapAction="urn:empty"/>
      <input><s:body use="literal"/>
        <s:header message="tns:Check" part="check" use="literal">
          <s:headerfault message="tns:CheckFault" part="checkFault" use="literal"/>
        </s:header>
      </input>
      <output><s:body use="literal"/><s:header message="tns:Accepted" part="accepted" use="literal"/></output>
    </operation>
  </binding>
  <service name="HeaderService"><port name="HeaderPort" binding="tns:HeaderBinding">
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

    $call = static function (string $xml, string $path = '/') use ($address): void {
        $reply = file_get_contents("http://$address$path", false, stream_context_create(['http' => [
            'method' => 'POST',
            'header' => 'Content-Type: application/soap+xml',
            'content' => $xml,
            'ignore_errors' => true,
            'timeout' => 3,
        ]]));
        echo explode(' ', http_get_last_response_headers()[0])[1], "\n", $reply;
    };
    $envelope = '<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:t="urn:headers">';
    foreach (['ok', 'bad'] as $value) {
        $call('<?xml version="1.0" encoding="UTF8"?>' . $envelope
            . "<env:Header><t:check env:mustUnderstand=\"1\">$value</t:check></env:Header><env:Body/></env:Envelope>");
    }
    $call('<!DOCTYPE env:Envelope [<!ELEMENT env:Envelope ANY>]>' . $envelope . '<env:Body/></env:Envelope>', '/explicit');
    foreach (['Envelope', 'DOC'] as $declaration) {
        $call("<!DOCTYPE $declaration [<!ELEMENT Envelope ANY>]>"
            . '<Envelope xmlns="http://schemas.xmlsoap.org/soap/envelope/"><Body/></Envelope>', '/explicit');
    }
} finally {
    proc_terminate($server);
    foreach ($pipes as $pipe) {
        fclose($pipe);
    }
    proc_close($server);
    unlink($wsdl);
}
"#)
        .with_script()
        .check(r#"200
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:ns1="urn:headers"><env:Header><ns1:accepted>ready</ns1:accepted></env:Header><env:Body/></env:Envelope>
500
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:ns1="urn:headers"><env:Header><ns1:checkFault>Use a supported value</ns1:checkFault></env:Header><env:Body><env:Fault><env:Code><env:Value>env:Sender</env:Value></env:Code><env:Reason><env:Text xml:lang="en">Invalid header</env:Text></env:Reason></env:Fault></env:Body></env:Envelope>
500
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope"><env:Body><env:Fault><env:Code><env:Value>env:Receiver</env:Value></env:Code><env:Reason><env:Text xml:lang="en">DTD are not supported by SOAP</env:Text></env:Reason></env:Fault></env:Body></env:Envelope>
500
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope"><env:Body><env:Fault><env:Code><env:Value>env:Receiver</env:Value></env:Code><env:Reason><env:Text xml:lang="en">DTD are not supported by SOAP</env:Text></env:Reason></env:Fault></env:Body></env:Envelope>
500
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/"><SOAP-ENV:Body><SOAP-ENV:Fault><faultcode>SOAP-ENV:Server</faultcode><faultstring>DTD are not supported by SOAP</faultstring></SOAP-ENV:Fault></SOAP-ENV:Body></SOAP-ENV:Envelope>
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn http_keep_alive() {
    super::Case::new(
        "soap/http_keep_alive.php",
        r#"<?php
// requires: soap

if (($argv[1] ?? '') === '--serve') {
    $listener = stream_socket_server('tcp://127.0.0.1:0');
    $address = stream_socket_get_name($listener, false);
    echo $address, "\n";
    flush();
    $connections = [];
    $next = 0;
    while (true) {
        $read = [$listener, ...array_values($connections)];
        $write = $except = null;
        if (!stream_select($read, $write, $except, 5)) {
            exit(1);
        }
        foreach ($read as $socket) {
            if ($socket === $listener) {
                $connections[++$next] = stream_socket_accept($listener, 0);
                continue;
            }
            $id = array_search($socket, $connections, true);
            $line = fgets($socket);
            if ($line === false) {
                unset($connections[$id]);
                fclose($socket);
                continue;
            }
            [$method, $path] = explode(' ', $line);
            $length = 0;
            $clientClose = false;
            while (($line = fgets($socket)) !== false && $line !== "\r\n") {
                if (str_starts_with($line, 'Content-Length:')) {
                    $length = (int) substr($line, 15);
                }
                if (strcasecmp(trim($line), 'Connection: close') === 0) {
                    $clientClose = true;
                }
            }
            $request = $length > 0 ? stream_get_contents($socket, $length) : '';
            if ($path === '/dir/redirect' || $path === '/dir/x') {
                $redirect = $path === '/dir/redirect'
                    ? "302 Found\r\nLocation: x\r\nContent-Length: 4\r\n\r\nhop1"
                    : "307 Temporary Redirect\r\nLocation: //$address/redirect-target\r\n"
                        . "Transfer-Encoding: chunked\r\n\r\n4\r\nhop2\r\n0\r\n\r\n";
                fwrite($socket, "HTTP/1.1 $redirect");
                continue;
            }

            $body = $path === '/redirect-target' ? "$id:$method:$request" : (string) $id;
            $serverClose = $clientClose || $path === '/close' || $path === '/last';
            $connection = $serverClose ? "Connection: close\r\n" : '';
            $response = match ($path) {
                '/chunked' => "Transfer-Encoding: chunked\r\n\r\n"
                    . dechex(strlen($body)) . ";tag=test\r\n$body\r\n0\r\nX-Checksum: done\r\n\r\n",
                '/empty' => "Content-Length: 0\r\n\r\n",
                '/unframed' => "\r\n$body",
                default => "Content-Length: " . strlen($body) . "\r\n\r\n$body",
            };
            fwrite($socket, "HTTP/1.1 200 OK\r\n$connection$response");
            if ($serverClose || $path === '/hangup') {
                unset($connections[$id]);
                fclose($socket);
            }
            if ($path === '/last') {
                exit;
            }
        }
    }
}

$server = proc_open(
    [PHP_BINARY, '-n', __FILE__, '--serve'],
    [0 => ['pipe', 'r'], 1 => ['pipe', 'w']],
    $pipes,
);
fclose($pipes[0]);
stream_set_timeout($pipes[1], 5);
$location = 'http://' . trim(fgets($pipes[1]));
$options = ['location' => $location, 'uri' => 'urn:test', 'connection_timeout' => 2];
$call = static function (SoapClient $client, string $path) use ($location): void {
    try {
        var_dump($client->__doRequest('test', $location . '/' . $path, 'urn:test', SOAP_1_1));
    } catch (SoapFault $error) {
        echo $error->faultstring, "\n";
    }
};

try {
    $client = new SoapClient(null, $options);
    $call($client, 'size');
    $clone = clone $client;
    $client->__construct(null, $options);
    $call($client, 'size');
    $call($clone, 'size');
    $call($client, 'size');
    $call($client, 'dir/redirect');
    unset($clone);
    foreach (['size', 'chunked', 'empty', 'close', 'hangup'] as $path) {
        $call($client, $path);
    }
    usleep(50000);
    $call($client, 'size');

    $disabled = new SoapClient(null, $options + ['keep_alive' => false]);
    $call($disabled, 'size');
    $call($disabled, 'size');

    $limited = new SoapClient(null, $options + ['stream_context' => stream_context_create([
        'http' => ['max_redirects' => '1'],
    ])]);
    $limited->__setLocation($location . '/dir/redirect');
    try {
        $limited->ping();
    } catch (SoapFault $error) {
        echo $error->faultstring, "\n";
    }
    $call($limited, 'size');

    $call($client, 'unframed');
    $client->__setLocation($location . '/unframed');
    try {
        $client->ping();
    } catch (SoapFault $error) {
        echo $error->faultstring, "\n";
    }
    $call($client, 'last');
} finally {
    fclose($pipes[1]);
    proc_close($server);
}
"#,
    )
    .with_script()
    .check(
        r#"string(1) "1"
string(1) "1"
string(1) "1"
string(1) "1"
string(11) "1:POST:test"
string(1) "1"
string(1) "1"
string(0) ""
string(1) "1"
string(1) "2"
string(1) "3"
string(1) "4"
string(1) "5"
Redirection limit reached, aborting
string(1) "6"
NULL
Error Fetching http body, No Content-Length, connection closed or chunked data
string(1) "8"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-soap")]
#[test]
fn http_literal_schema() {
    super::Case::new("soap/http_literal_schema.php", r#"<?php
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
"#)
        .with_script()
        .check(r#"{"code":41,"zone":"west","matrix":[[1,2],[3,4]]}
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:literal" xmlns:xsd="http://www.w3.org/2001/XMLSchema"><SOAP-ENV:Body><ns1:inspectRecord><record><ns1:code>41</ns1:code><zone>west</zone><ns1:matrix><xsd:int>1</xsd:int><xsd:int>2</xsd:int><xsd:int>3</xsd:int><xsd:int>4</xsd:int></ns1:matrix></record></ns1:inspectRecord></SOAP-ENV:Body></SOAP-ENV:Envelope>
array(3) {
  [0]=>
  int(9)
  [1]=>
  int(8)
  [2]=>
  int(7)
}
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:ns1="urn:literal"><SOAP-ENV:Body><ns1:numbers><xsd:int>7</xsd:int><xsd:int>8</xsd:int><xsd:int>9</xsd:int></ns1:numbers></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:ns1="urn:literal"><SOAP-ENV:Body><ns1:numbers><xsd:int>9</xsd:int><xsd:int>8</xsd:int><xsd:int>7</xsd:int></ns1:numbers></SOAP-ENV:Body></SOAP-ENV:Envelope>
array(0) {
}
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn http_rpc_binding() {
    super::Case::new("soap/http_rpc_binding.php", r#"<?php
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
"#)
        .with_script()
        .check(r#"200 ["A","B"]
200 [null,"B"]
200 ["A","default"]
200 ["A","B"]
500 Error cannot find parameter
4100FF
5151442F
string(6) "4100ff"
bool(true)
bool(true)
string(6) "4100ff"
string(6) "4100ff"
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn http_transport() {
    super::Case::new("soap/http_transport.php", r#"<?php
// requires: soap

$directory = sys_get_temp_dir() . '/soap-transport-' . bin2hex(random_bytes(8));
mkdir($directory);
$router = "$directory/soap.php";
$log = "$directory/server.log";
file_put_contents($router, <<<'PHP'
<?php
header('Content-Type: application/soap+xml');
header('X-Soap-Reply: accepted');
if ($_SERVER['REQUEST_URI'] === '/orders/new') {
    header('Set-Cookie: receipt=23;path=/orders');
}
if ($_SERVER['REQUEST_URI'] === '/orders/redirect') {
    header('Set-Cookie: redirected=1;path=/');
    header('Location: /status');
    header('Content-Length: 0');
    exit;
}
echo '<s:Envelope xmlns:s="http://www.w3.org/2003/05/soap-envelope"><s:Body><testResponse/></s:Body></s:Envelope>';
PHP);

$listener = stream_socket_server('tcp://127.0.0.1:0');
$address = stream_socket_get_name($listener, false);
fclose($listener);
$server = proc_open([PHP_BINARY, '-n', '-S', $address, $router],
    [1 => ['file', $log, 'a'], 2 => ['file', $log, 'a']], $pipes);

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
    $client = new SoapClient(null, [
        'location' => "http://$address/orders/new",
        'uri' => 'urn:orders',
        'trace' => true,
        'soap_version' => SOAP_1_2,
        'connection_timeout' => 2,
        'stream_context' => stream_context_create(['http' => [
            'content_type' => 'Multipart/Related',
            'header' => ['MIME-Version: 1.0'],
        ]]),
    ]);
    $client->__setCookie('manual', 'active');
    foreach (['/orders/new', '/orders/next', '/orders/redirect'] as $path) {
        $client->__setLocation("http://$address$path");
        $client->__soapCall('test', []);
        echo str_replace($address, '[local]', $client->__getLastRequestHeaders());
        var_dump(str_contains($client->__getLastResponseHeaders(), 'X-Soap-Reply: accepted'));
    }
    $client->__setCookie('manual');
    var_dump($client->__getCookies());
} finally {
    proc_terminate($server);
    proc_close($server);
    unlink($log);
    unlink($router);
    rmdir($directory);
}
"#)
        .with_script()
        .check(b"POST /orders/new HTTP/1.1\r\nHost: [local]\r\nConnection: Keep-Alive\r\nUser-Agent: PHP-SOAP/8.5.14-dev\r\nContent-Type: Multipart/Related; action=\"urn:orders#test\"\r\nContent-Length: 333\r\nCookie: manual=active\r\nMIME-Version: 1.0\r\n\r\nbool(true)\nPOST /orders/next HTTP/1.1\r\nHost: [local]\r\nConnection: Keep-Alive\r\nUser-Agent: PHP-SOAP/8.5.14-dev\r\nContent-Type: Multipart/Related; action=\"urn:orders#test\"\r\nContent-Length: 333\r\nCookie: manual=active; receipt=23\r\nMIME-Version: 1.0\r\n\r\nbool(true)\nPOST /status HTTP/1.1\r\nHost: [local]\r\nConnection: Keep-Alive\r\nUser-Agent: PHP-SOAP/8.5.14-dev\r\nContent-Type: Multipart/Related; action=\"urn:orders#test\"\r\nContent-Length: 333\r\nCookie: manual=active; redirected=1\r\nMIME-Version: 1.0\r\n\r\nbool(true)\narray(2) {\n  [\"receipt\"]=>\n  array(3) {\n    [0]=>\n    string(2) \"23\"\n    [1]=>\n    string(7) \"/orders\"\n    [2]=>\n    string(9) \"127.0.0.1\"\n  }\n  [\"redirected\"]=>\n  array(3) {\n    [0]=>\n    string(1) \"1\"\n    [1]=>\n    string(1) \"/\"\n    [2]=>\n    string(9) \"127.0.0.1\"\n  }\n}\n", 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn non_wsdl_rpc() {
    super::Case::new("soap/non_wsdl_rpc.php", r#"<?php
// requires: soap

class Inventory {
    public function reserve(int $sku, int $quantity): int {
        return $sku * $quantity;
    }

    public function reject(): never {
        throw new SoapFault('InventoryFault', 'Item is no longer available');
    }
}

class LoopbackInventoryClient extends SoapClient {
    public function __construct(private SoapServer $server, int $version) {
        parent::__construct(null, [
            'uri' => 'urn:inventory',
            'location' => 'http://localhost/inventory',
            'soap_version' => $version,
            'trace' => true,
            'exceptions' => false,
        ]);
    }

    public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
        ob_start();
        $this->server->handle($request);
        return ob_get_clean();
    }
}

foreach ([SOAP_1_1, SOAP_1_2] as $version) {
    $server = new SoapServer(null, [
        'uri' => 'urn:inventory',
        'soap_version' => $version,
        'trace' => true,
    ]);
    $server->setObject(new Inventory());
    $client = new LoopbackInventoryClient($server, $version);
    var_dump($client->reserve(42, 3));
    echo $client->__getLastRequest(), $client->__getLastResponse();
    $fault = $client->reject();
    var_dump(is_soap_fault($fault), $fault->faultcode, $fault->getMessage());
}
"#)
        .check(r#"int(126)
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:inventory" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:reserve><param0 xsi:type="xsd:int">42</param0><param1 xsi:type="xsd:int">3</param1></ns1:reserve></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:inventory" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:reserveResponse><return xsi:type="xsd:int">126</return></ns1:reserveResponse></SOAP-ENV:Body></SOAP-ENV:Envelope>
bool(true)
string(14) "InventoryFault"
string(27) "Item is no longer available"
int(126)
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:ns1="urn:inventory" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:enc="http://www.w3.org/2003/05/soap-encoding"><env:Body><ns1:reserve env:encodingStyle="http://www.w3.org/2003/05/soap-encoding"><param0 xsi:type="xsd:int">42</param0><param1 xsi:type="xsd:int">3</param1></ns1:reserve></env:Body></env:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:ns1="urn:inventory" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:enc="http://www.w3.org/2003/05/soap-encoding"><env:Body xmlns:rpc="http://www.w3.org/2003/05/soap-rpc"><ns1:reserveResponse env:encodingStyle="http://www.w3.org/2003/05/soap-encoding"><rpc:result>return</rpc:result><return xsi:type="xsd:int">126</return></ns1:reserveResponse></env:Body></env:Envelope>
bool(true)
string(14) "InventoryFault"
string(27) "Item is no longer available"
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn schema_attributes() {
    super::Case::new("soap/schema_attributes.php", r#"<?php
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
"#)
        .check(r#"struct AttributeItem {
 string _;
 string code;
 int quantity;
}
object(stdClass)#@ID5@ (3) {
  ["_"]=>
  string(7) "payload"
  ["code"]=>
  string(3) "A&B"
  ["quantity"]=>
  int(7)
}
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:attrs"><SOAP-ENV:Body><ns1:echoItemRequest code="A&amp;B" quantity="7">payload</ns1:echoItemRequest></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:attrs"><SOAP-ENV:Body><ns1:echoItemResponse code="A&amp;B" quantity="7">payload</ns1:echoItemResponse></SOAP-ENV:Body></SOAP-ENV:Envelope>
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn schema_particles() {
    super::Case::new("soap/schema_particles.php", r#"<?php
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
"#)
        .check(r#"string(13) "Tools & parts"
int(3)
string(5) "TRK-7"
NULL
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:shipments"><SOAP-ENV:Body><ns1:sendRequest><ns1:parcel><ns1:description>Tools &amp; parts</ns1:description><ns1:quantity>3</ns1:quantity></ns1:parcel><ns1:tracking>TRK-7</ns1:tracking><ns1:carrier>Mail</ns1:carrier></ns1:sendRequest></SOAP-ENV:Body></SOAP-ENV:Envelope>
string(13) "Tools & parts"
int(3)
NULL
string(8) "Depot 12"
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:shipments"><SOAP-ENV:Body><ns1:sendRequest><ns1:parcel><ns1:description>Tools &amp; parts</ns1:description><ns1:quantity>3</ns1:quantity></ns1:parcel><ns1:pickup>Depot 12</ns1:pickup></ns1:sendRequest></SOAP-ENV:Body></SOAP-ENV:Envelope>
string(13) "Tools & parts"
int(3)
string(5) "TRK-8"
NULL
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:shipments"><SOAP-ENV:Body><ns1:sendRequest><ns1:parcel><ns1:description>Tools &amp; parts</ns1:description><ns1:quantity>3</ns1:quantity></ns1:parcel><ns1:tracking>TRK-8</ns1:tracking></ns1:sendRequest></SOAP-ENV:Body></SOAP-ENV:Envelope>
string(13) "Tools & parts"
int(3)
NULL
NULL
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:shipments"><SOAP-ENV:Body><ns1:sendRequest><ns1:parcel><ns1:description>Tools &amp; parts</ns1:description><ns1:quantity>3</ns1:quantity></ns1:parcel></ns1:sendRequest></SOAP-ENV:Body></SOAP-ENV:Envelope>
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn server_headers() {
    super::Case::new("soap/server_headers.php", r#"<?php
// requires: soap

class HeaderService {
    private array $entries;

    public function __construct(string $prefix) {
        $this->entries = [$prefix];
    }

    public function Record(string $value): void {
        $this->entries[] = $value;
    }

    public function Confirm(string $value): SoapHeader {
        $this->entries[] = $value;
        return new SoapHeader('urn:metadata', 'Recorded', implode(',', $this->entries));
    }

    public function read(): string {
        return implode(',', $this->entries);
    }
}

foreach ([SOAP_1_1, SOAP_1_2] as $version) {
    $server = new SoapServer(null, ['uri' => 'urn:service', 'actor' => 'urn:selected']);
    $server->setClass(HeaderService::class, 'initial');
    $client = new class($server, $version) extends SoapClient {
        public function __construct(private SoapServer $server, int $version) {
            parent::__construct(null, [
                'uri' => 'urn:service',
                'location' => 'http://localhost/service',
                'soap_version' => $version,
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
    };
    $headers = [
        new SoapHeader('urn:metadata', 'Record', 'default'),
        new SoapHeader('urn:metadata', 'Unknown', 'ignored', true, 'urn:other'),
        new SoapHeader('urn:metadata', 'Record', 'next', true, SOAP_ACTOR_NEXT),
        new SoapHeader('urn:metadata', 'Confirm', 'selected', true, 'urn:selected'),
    ];
    var_dump($client->__soapCall('read', [], null, $headers, $output), $output);
    echo $client->__getLastResponse();
    var_dump($client->read());
}
"#)
        .check(r#"string(29) "initial,default,next,selected"
array(1) {
  ["Recorded"]=>
  string(29) "initial,default,next,selected"
}
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:metadata" xmlns:ns2="urn:service" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Header><ns1:Recorded>initial,default,next,selected</ns1:Recorded></SOAP-ENV:Header><SOAP-ENV:Body><ns2:readResponse><return xsi:type="xsd:string">initial,default,next,selected</return></ns2:readResponse></SOAP-ENV:Body></SOAP-ENV:Envelope>
string(7) "initial"
string(29) "initial,default,next,selected"
array(1) {
  ["Recorded"]=>
  string(29) "initial,default,next,selected"
}
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:ns1="urn:metadata" xmlns:ns2="urn:service" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:enc="http://www.w3.org/2003/05/soap-encoding"><env:Header><ns1:Recorded>initial,default,next,selected</ns1:Recorded></env:Header><env:Body xmlns:rpc="http://www.w3.org/2003/05/soap-rpc"><ns2:readResponse env:encodingStyle="http://www.w3.org/2003/05/soap-encoding"><rpc:result>return</rpc:result><return xsi:type="xsd:string">initial,default,next,selected</return></ns2:readResponse></env:Body></env:Envelope>
string(7) "initial"
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn simple_types() {
    super::Case::new("soap/simple_types.php", r#"<?php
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
"#)
        .check(r#"array (
  0 => 'int BaseSmallInt',
  1 => 'BaseSmallInt NarrowSmallInt',
  2 => 'list RestrictedIntList {NarrowSmallInt}',
  3 => 'union IntOrWord {,int,string}',
  4 => 'struct Inspection {
 NarrowSmallInt restricted;
 RestrictedIntList numbers;
 IntOrWord choice;
}',
  5 => 'string rootSimple',
  6 => 'base64Binary ArchiveChunk',
)
{"values":[4,"1 2 -3","7"],"types":["int","string","string"]}
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:simple-types"><SOAP-ENV:Body><ns1:inspectRequest><ns1:restricted>4</ns1:restricted><ns1:numbers>1 2 -3</ns1:numbers><ns1:choice>7</ns1:choice></ns1:inspectRequest></SOAP-ENV:Body></SOAP-ENV:Envelope>

{"values":[-3,"7","two words"],"types":["int","string","string"]}
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:simple-types"><SOAP-ENV:Body><ns1:inspectRequest><ns1:restricted>-3</ns1:restricted><ns1:numbers>7</ns1:numbers><ns1:choice>two words</ns1:choice></ns1:inspectRequest></SOAP-ENV:Body></SOAP-ENV:Envelope>

{"values":[0,"","empty"],"types":["int","string","string"]}
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:simple-types"><SOAP-ENV:Body><ns1:inspectRequest><ns1:restricted>0</ns1:restricted><ns1:numbers></ns1:numbers><ns1:choice>empty</ns1:choice></ns1:inspectRequest></SOAP-ENV:Body></SOAP-ENV:Envelope>

{"root":"anonymous","type":"string"}
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:simple-types"><SOAP-ENV:Body><ns1:rootSimple>anonymous</ns1:rootSimple></SOAP-ENV:Body></SOAP-ENV:Envelope>

4100ff
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:simple-types"><SOAP-ENV:Body><ns1:archiveChunk>QQD/</ns1:archiveChunk></SOAP-ENV:Body></SOAP-ENV:Envelope>

"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn single_element_arrays() {
    super::Case::new("soap/single_element_arrays.php", r#"<?php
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
"#)
        .check(r#"[0,0,"missing","missing",null]
[0,0,"string","string","fragile"]
[0,0,"array","array",["fragile","cold"]]
[0,0,"null","null",null]
[0,1,"missing","missing",null]
[0,1,"string","array",["fragile"]]
[0,1,"array","array",["fragile","cold"]]
[0,1,"null","null",null]
[1,0,"missing","missing",null]
[1,0,"array","string","fragile"]
[1,0,"array","array",["fragile","cold"]]
[1,0,"null","null",null]
[1,1,"missing","missing",null]
[1,1,"array","array",["fragile"]]
[1,1,"array","array",["fragile","cold"]]
[1,1,"null","null",null]
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn soap_var_wsdl() {
    super::Case::new("soap/soap_var_wsdl.php", r#"<?php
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
"#)
        .check(r#"CASE plain-wsdl-names
REQUEST
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:soapvar-oracle"><SOAP-ENV:Body><ns1:submit><ns1:declaredField>alpha</ns1:declaredField><ns1:declaredNumber>7</ns1:declaredNumber></ns1:submit></SOAP-ENV:Body></SOAP-ENV:Envelope>

END
CASE explicit-node-and-type
REQUEST
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:custom" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:ns2="urn:custom-node" xmlns:ns3="urn:soapvar-oracle"><SOAP-ENV:Body><ns3:submit><ns3:declaredField xsi:type="ns1:CustomType">alpha</ns3:declaredField><ns3:declaredNumber xsi:type="ns1:CustomInt">7</ns3:declaredNumber></ns3:submit></SOAP-ENV:Body></SOAP-ENV:Envelope>

END
CASE explicit-node-only
REQUEST
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:renamed" xmlns:ns2="urn:soapvar-oracle"><SOAP-ENV:Body><ns2:submit><ns2:declaredField>alpha</ns2:declaredField><ns2:declaredNumber>7</ns2:declaredNumber></ns2:submit></SOAP-ENV:Body></SOAP-ENV:Envelope>

END
CASE explicit-document-part
REQUEST
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:custom" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:ns2="urn:custom-node"><SOAP-ENV:Body><ns2:explicitParam xsi:type="ns1:CustomType">alpha</ns2:explicitParam></SOAP-ENV:Body></SOAP-ENV:Envelope>

END
CASE declared-document-part
REQUEST
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/"><SOAP-ENV:Body><designatedParam>alpha</designatedParam></SOAP-ENV:Body></SOAP-ENV:Envelope>

END
"#.as_bytes(), 0);
}

#[cfg(all(feature = "ext-simplexml", feature = "ext-soap"))]
#[test]
fn typemap() {
    super::Case::new("soap/typemap.php", r#"<?php
// requires: soap simplexml

$wsdl = <<<'WSDL'
<definitions xmlns="http://schemas.xmlsoap.org/wsdl/" xmlns:tns="urn:catalog" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:soap="http://schemas.xmlsoap.org/wsdl/soap/" targetNamespace="urn:catalog">
  <types><xsd:schema targetNamespace="urn:catalog">
    <xsd:complexType name="book"><xsd:sequence><xsd:element name="title" type="xsd:string"/><xsd:element name="copies" type="xsd:int"/></xsd:sequence></xsd:complexType>
  </xsd:schema></types>
  <message name="UpdateInput"><part name="book" type="tns:book"/></message>
  <message name="UpdateOutput"><part name="book" type="tns:book"/></message>
  <portType name="Catalog"><operation name="update"><input message="tns:UpdateInput"/><output message="tns:UpdateOutput"/></operation></portType>
  <binding name="CatalogBinding" type="tns:Catalog"><soap:binding style="rpc" transport="http://schemas.xmlsoap.org/soap/http"/>
    <operation name="update"><soap:operation soapAction="urn:catalog#update"/><input><soap:body use="encoded" namespace="urn:catalog" encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"/></input><output><soap:body use="encoded" namespace="urn:catalog" encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"/></output>
    </operation>
  </binding>
  <service name="CatalogService"><port name="CatalogPort" binding="tns:CatalogBinding"><soap:address location="local"/></port></service>
</definitions>
WSDL;
$path = tempnam(sys_get_temp_dir(), 'php-rs-typemap-');
file_put_contents($path, $wsdl);

class Book { public function __construct(public string $title, public int $copies) {} }
function book_to_xml(Book $book): string {
    if ($book->title === 'fail-to') throw new SoapFault('Client', 'to_xml callback failed');
    return '<book><title>' . htmlspecialchars($book->title, ENT_XML1) . '</title><copies>' . ($book->copies * 2) . '</copies></book>';
}
function book_from_xml(string $source): Book {
    $xml = simplexml_load_string($source);
    if ((string) $xml->title === 'fail-from') throw new SoapFault('Client', 'from_xml callback failed');
    return new Book((string) $xml->title, intdiv((int) $xml->copies, 2));
}
$typemap = [['type_name' => 'book', 'type_ns' => 'urn:catalog', 'to_xml' => static fn(Book $book) => book_to_xml($book), 'from_xml' => 'book_from_xml']];

class Catalog { public function update(Book $book): Book { $book->copies++; return $book; } }
try {
    $server = new SoapServer($path, ['cache_wsdl' => WSDL_CACHE_NONE, 'typemap' => $typemap]);
    $server->setObject(new Catalog());
    class DirectClient extends SoapClient {
        public SoapServer $server;
        public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
            ob_start(); $this->server->handle($request); return ob_get_clean();
        }
    }
    $client = new DirectClient($path, ['cache_wsdl' => WSDL_CACHE_NONE, 'location' => 'local', 'typemap' => $typemap]);
    $client->server = $server;
    $book = $client->update(new Book('Stock & lists', 5));
    echo $book->title, '|', $book->copies, '|', get_class($book), "\n";
    foreach (['fail-to', 'fail-from'] as $title) {
        try { $client->update(new Book($title, 1)); } catch (SoapFault $e) { echo $title, '|', $e->faultcode, '|', $e->getMessage(), "\n"; }
    }

} finally {
    unlink($path);
}
"#)
        .check(r#"Stock & lists|6|Book
fail-to|Client|to_xml callback failed
fail-from|SOAP-ENV:Client|from_xml callback failed
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn wire_references() {
    super::Case::new("soap/wire_references.php", r##"<?php
// requires: soap

class SharedInventory {
    public function catalog(): array {
        $item = (object) ['label' => 'multi & shared', 'quantity' => 7];
        return [[$item], [$item], $item];
    }

    public function check(object $first, object $second): bool {
        return $first === $second && $first->label === 'outbound';
    }

    public function cycle(): object {
        $sample = (object) ['name' => 'root'];
        $sample->next = (object) ['parent' => $sample];
        return $sample;
    }
}

class SharedInventoryClient extends SoapClient {
    public function __construct(private SoapServer $server, int $version) {
        parent::__construct(null, [
            'uri' => 'urn:shared-inventory',
            'location' => 'http://localhost/shared-inventory',
            'soap_version' => $version,
            'trace' => true,
        ]);
    }

    public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
        ob_start();
        $this->server->handle($request);
        return ob_get_clean();
    }
}

foreach ([SOAP_1_1, SOAP_1_2] as $version) {
    $server = new SoapServer(null, [
        'uri' => 'urn:shared-inventory',
        'soap_version' => $version,
    ]);
    $server->setObject(new SharedInventory());
    $client = new SharedInventoryClient($server, $version);
    $catalog = $client->catalog();
    $record = $catalog[0][0];
    var_dump($record->label, $record->quantity, $record === $catalog[1][0], $record === $catalog[2]);
    $record->quantity++;
    var_dump($catalog[2]->quantity);
    $id = $version === SOAP_1_1 ? 'id="ref1"' : 'enc:id="ref1"';
    $ref = $version === SOAP_1_1 ? 'href="#ref1"' : 'enc:ref="#ref1"';
    var_dump(substr_count($client->__getLastResponse(), $id), substr_count($client->__getLastResponse(), $ref));
    $item = (object) ['label' => 'outbound'];
    var_dump($client->check($item, $item));
    $cycle = $client->cycle();
    var_dump($cycle->next->parent === $cycle);
}
"##)
        .check(r#"string(14) "multi & shared"
int(7)
bool(true)
bool(true)
int(8)
int(1)
int(2)
bool(true)
bool(true)
string(14) "multi & shared"
int(7)
bool(true)
bool(true)
int(8)
int(1)
int(2)
bool(true)
bool(true)
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn wsdl_document() {
    super::Case::new("soap/wsdl_document.php", r#"<?php
// requires: soap
class DocumentInventory {
    public function quote(object $request): array {
        return ['total' => $request->quantity * 2.5, 'available' => $request->sku === 'A&B'];
    }

    public function echoValue(int $value): int {
        return $value + 1;
    }
}

class DocumentLoopbackClient extends SoapClient {
    public function __construct(string $wsdl, private SoapServer $server) {
        parent::__construct($wsdl, ['trace' => true, 'cache_wsdl' => WSDL_CACHE_NONE]);
    }

    public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
        ob_start();
        $this->server->handle($request);
        return ob_get_clean();
    }
}

$wsdl = __DIR__ . '/document.wsdl';
$server = new SoapServer($wsdl, ['cache_wsdl' => WSDL_CACHE_NONE]);
$server->setObject(new DocumentInventory());
$client = new DocumentLoopbackClient($wsdl, $server);
var_dump($client->__getFunctions(), $client->__getTypes());
$quote = $client->quote(['quantity' => 3, 'sku' => 'A&B']);
var_dump($quote->total, $quote->available);
echo $client->__getLastRequest(), $client->__getLastResponse();
var_dump($client->echoValue(8));
echo $client->__getLastRequest(), $client->__getLastResponse();
"#)
        .with_script()
        .fixture("soap/document.wsdl", include_bytes!("../../../../tests/cases/soap/document.wsdl"))
        .check(r#"array(2) {
  [0]=>
  string(37) "Quote quote(quoteRequest $parameters)"
  [1]=>
  string(25) "int echoValue(int $value)"
}
array(2) {
  [0]=>
  string(67) "struct quoteRequest {
 string sku;
 int quantity;
 string coupon;
}"
  [1]=>
  string(51) "struct Quote {
 double total;
 boolean available;
}"
}
float(7.5)
bool(true)
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:inventory:document"><SOAP-ENV:Body><ns1:quoteRequest><ns1:sku>A&amp;B</ns1:sku><ns1:quantity>3</ns1:quantity></ns1:quoteRequest></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:inventory:document"><SOAP-ENV:Body><ns1:quoteResponse><ns1:total>7.5</ns1:total><ns1:available>true</ns1:available></ns1:quoteResponse></SOAP-ENV:Body></SOAP-ENV:Envelope>
int(9)
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:inventory:document"><SOAP-ENV:Body><ns1:echoRequest>8</ns1:echoRequest></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:inventory:document"><SOAP-ENV:Body><ns1:echoResponse>9</ns1:echoResponse></SOAP-ENV:Body></SOAP-ENV:Envelope>
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn wsdl_document_nested() {
    super::Case::new("soap/wsdl_document_nested.php", r#"<?php
// requires: soap
class NestedInventory {
    public function summarize(object $request): string {
        $items = [];
        foreach ($request->order->items as $item) {
            $items[] = ['sku' => $item->sku, 'qty' => $item->qty];
        }
        return json_encode([
            'order' => $request->order->id,
            'customer' => $request->order->customer->name,
            'address' => $request->order->customer->address->city,
            'items' => $items,
        ], JSON_UNESCAPED_SLASHES);
    }
}

class NestedDocumentLoopbackClient extends SoapClient {
    public function __construct(string $wsdl, private SoapServer $server) {
        parent::__construct($wsdl, ['trace' => true, 'cache_wsdl' => WSDL_CACHE_NONE]);
    }

    public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
        ob_start();
        $this->server->handle($request);
        return ob_get_clean();
    }
}

$wsdl = __DIR__ . '/document_nested.wsdl';
$server = new SoapServer($wsdl, ['cache_wsdl' => WSDL_CACHE_NONE]);
$server->setObject(new NestedInventory());
$client = new NestedDocumentLoopbackClient($wsdl, $server);

$request = [
    'order' => [
        'items' => [
            ['sku' => 'A&B', 'qty' => 2],
            ['sku' => 'C/D', 'qty' => 5],
        ],
        'customer' => [
            'address' => ['country' => 'FR', 'city' => 'Paris'],
            'name' => 'Ada',
        ],
        'id' => 'N-17',
    ],
];
$result = $client->summarize($request);
var_dump($result);
echo $client->__getLastRequest(), $client->__getLastResponse();
"#)
        .with_script()
        .fixture("soap/document_nested.wsdl", include_bytes!("../../../../tests/cases/soap/document_nested.wsdl"))
        .check(r#"string(105) "{"order":"N-17","customer":"Ada","address":"Paris","items":[{"sku":"A&B","qty":2},{"sku":"C/D","qty":5}]}"
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:inventory:document:nested" xmlns:ns2="urn:inventory:geography"><SOAP-ENV:Body><ns1:summarizeRequest><ns1:order><ns1:id>N-17</ns1:id><ns1:customer><ns1:name>Ada</ns1:name><ns1:address><ns2:city>Paris</ns2:city><ns2:country>FR</ns2:country></ns1:address></ns1:customer><ns1:items><ns1:sku>A&amp;B</ns1:sku><ns1:qty>2</ns1:qty></ns1:items><ns1:items><ns1:sku>C/D</ns1:sku><ns1:qty>5</ns1:qty></ns1:items></ns1:order></ns1:summarizeRequest></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:inventory:document:nested"><SOAP-ENV:Body><ns1:summarizeResponse>{"order":"N-17","customer":"Ada","address":"Paris","items":[{"sku":"A&amp;B","qty":2},{"sku":"C/D","qty":5}]}</ns1:summarizeResponse></SOAP-ENV:Body></SOAP-ENV:Envelope>
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn wsdl_document_parts() {
    super::Case::new("soap/wsdl_document_parts.php", r#"<?php
// requires: soap
class PartsInventory {
    public int $pings = 0;

    public function ping(): void {
        ++$this->pings;
    }

    public function otherMix(string $token, int $count): array {
        return ['accepted' => false, 'replyCode' => $count];
    }

    public function mix(string $token, ?int $count): array {
        return ['accepted' => $token === 'alpha', 'replyCode' => strlen($token) + $count];
    }
}

class PartsLoopbackClient extends SoapClient {
    public function __construct(string $wsdl, private SoapServer $server) {
        parent::__construct($wsdl, ['trace' => true, 'cache_wsdl' => WSDL_CACHE_NONE]);
    }

    public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
        ob_start();
        $this->server->handle($request);
        return ob_get_clean();
    }
}

$wsdl = __DIR__ . '/document_parts.wsdl';
$server = new SoapServer($wsdl, ['cache_wsdl' => WSDL_CACHE_NONE]);
$implementation = new PartsInventory();
$server->setObject($implementation);
$client = new PartsLoopbackClient($wsdl, $server);
var_dump($client->__getFunctions(), $client->__getTypes());
var_dump($client->ping(), $implementation->pings);
echo $client->__getLastRequest(), $client->__getLastResponse();
$result = $client->mix('alpha', 7);
var_dump($result);
echo $client->__getLastRequest(), $client->__getLastResponse();
var_dump($client->mix('', null));
echo $client->__getLastRequest(), $client->__getLastResponse();
"#)
        .with_script()
        .fixture("soap/document_parts.wsdl", include_bytes!("../../../../tests/cases/soap/document_parts.wsdl"))
        .check(r#"array(3) {
  [0]=>
  string(11) "void ping()"
  [1]=>
  string(75) "list(int $replyCode, boolean $accepted) otherMix(string $token, int $count)"
  [2]=>
  string(70) "list(int $replyCode, boolean $accepted) mix(string $token, int $count)"
}
array(0) {
}
NULL
int(1)
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/"><SOAP-ENV:Body/></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/"><SOAP-ENV:Body/></SOAP-ENV:Envelope>
array(2) {
  ["replyCode"]=>
  int(12)
  ["accepted"]=>
  bool(true)
}
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:parts:alpha" xmlns:ns2="urn:parts:beta"><SOAP-ENV:Body><ns1:value>alpha</ns1:value><ns2:value>7</ns2:value></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:parts:beta" xmlns:ns2="urn:parts:alpha"><SOAP-ENV:Body><ns1:reply>true</ns1:reply><ns2:reply>12</ns2:reply></SOAP-ENV:Body></SOAP-ENV:Envelope>
array(2) {
  ["replyCode"]=>
  int(0)
  ["accepted"]=>
  bool(false)
}
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:parts:alpha" xmlns:ns2="urn:parts:beta"><SOAP-ENV:Body><ns1:value></ns1:value><ns2:value/></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:parts:beta" xmlns:ns2="urn:parts:alpha"><SOAP-ENV:Body><ns1:reply>false</ns1:reply><ns2:reply>0</ns2:reply></SOAP-ENV:Body></SOAP-ENV:Envelope>
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn wsdl_imports() {
    super::Case::new("soap/wsdl_imports.php", r#"<?php
// requires: soap
class ImportedInventoryClient extends SoapClient {
    public function __construct(string $wsdl, private SoapServer $server) {
        parent::__construct($wsdl, ['trace' => true, 'cache_wsdl' => WSDL_CACHE_NONE]);
    }

    public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
        ob_start();
        $this->server->handle($request);
        return ob_get_clean();
    }
}

function inStock(string $sku): bool {
    return $sku === 'A&B';
}

$wsdl = __DIR__ . '/imports/service.wsdl';
$server = new SoapServer($wsdl, ['cache_wsdl' => WSDL_CACHE_NONE]);
$server->addFunction('inStock');
$client = new ImportedInventoryClient($wsdl, $server);
var_dump($client->__getFunctions(), $client->inStock('A&B'), $client->inStock('B'));
echo $client->__getLastRequest(), $client->__getLastResponse();
"#)
        .with_script()
        .fixture("soap/document.wsdl", include_bytes!("../../../../tests/cases/soap/document.wsdl"))
        .fixture("soap/document_nested.wsdl", include_bytes!("../../../../tests/cases/soap/document_nested.wsdl"))
        .fixture("soap/document_parts.wsdl", include_bytes!("../../../../tests/cases/soap/document_parts.wsdl"))
        .fixture("soap/imports/definitions/api.wsdl", include_bytes!("../../../../tests/cases/soap/imports/definitions/api.wsdl"))
        .fixture("soap/imports/definitions/binding.wsdl", include_bytes!("../../../../tests/cases/soap/imports/definitions/binding.wsdl"))
        .fixture("soap/imports/definitions/stock.xsd", include_bytes!("../../../../tests/cases/soap/imports/definitions/stock.xsd"))
        .fixture("soap/imports/service.wsdl", include_bytes!("../../../../tests/cases/soap/imports/service.wsdl"))
        .fixture("soap/imports/types.xsd", include_bytes!("../../../../tests/cases/soap/imports/types.xsd"))
        .fixture("soap/inventory.wsdl", include_bytes!("../../../../tests/cases/soap/inventory.wsdl"))
        .fixture("soap/rpc_encoded.wsdl", include_bytes!("../../../../tests/cases/soap/rpc_encoded.wsdl"))
        .check(r#"array(1) {
  [0]=>
  string(28) "boolean inStock(string $sku)"
}
bool(true)
bool(false)
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:inventory:types"><SOAP-ENV:Body><ns1:stockSku>B</ns1:stockSku></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:inventory:types"><SOAP-ENV:Body><ns1:stockAvailable>false</ns1:stockAvailable></SOAP-ENV:Body></SOAP-ENV:Envelope>
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn wsdl_rpc() {
    super::Case::new("soap/wsdl_rpc.php", r#"<?php
// requires: soap
class WsdlInventory {
    public function Reserve(int $sku, int $quantity): float {
        return $sku * $quantity;
    }
}

class WsdlLoopbackClient extends SoapClient {
    public function __construct(string $wsdl, private SoapServer $server) {
        parent::__construct($wsdl, ['trace' => true, 'cache_wsdl' => WSDL_CACHE_NONE]);
    }

    public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
        var_dump($location, $action, $version);
        ob_start();
        $this->server->handle($request);
        return ob_get_clean();
    }
}

$wsdl = __DIR__ . '/inventory.wsdl';
$server = new SoapServer($wsdl, ['cache_wsdl' => WSDL_CACHE_NONE]);
$server->setObject(new WsdlInventory());
$client = new WsdlLoopbackClient($wsdl, $server);
var_dump($client->__getFunctions());
var_dump($client->Reserve(42, 3));
echo $client->__getLastRequest(), $client->__getLastResponse();
"#)
        .with_script()
        .fixture("soap/inventory.wsdl", include_bytes!("../../../../tests/cases/soap/inventory.wsdl"))
        .check(r#"array(1) {
  [0]=>
  string(39) "double Reserve(int $sku, int $quantity)"
}
string(26) "http://localhost/inventory"
string(21) "urn:inventory#reserve"
int(1)
float(126)
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:inventory" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:Reserve><sku xsi:type="xsd:int">42</sku><quantity xsi:type="xsd:int">3</quantity></ns1:Reserve></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:inventory" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:ReserveResponse><total xsi:type="xsd:double">126</total></ns1:ReserveResponse></SOAP-ENV:Body></SOAP-ENV:Envelope>
"#.as_bytes(), 0);
}

#[cfg(feature = "ext-soap")]
#[test]
fn wsdl_rpc_encoded() {
    super::Case::new("soap/wsdl_rpc_encoded.php", r#"<?php
// requires: soap

class RpcEncodedCatalog {
    public function Lookup(object $catalog, array $quantities): array {
        return [$catalog, $quantities];
    }
}

class RpcEncodedLoopbackClient extends SoapClient {
    public function __construct(string $wsdl, private SoapServer $server, int $version) {
        parent::__construct($wsdl, ['soap_version' => $version, 'trace' => true, 'cache_wsdl' => WSDL_CACHE_NONE]);
    }

    public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
        ob_start();
        $this->server->handle($request);
        return ob_get_clean();
    }
}

$wsdl = __DIR__ . '/rpc_encoded.wsdl';
$server = new SoapServer($wsdl, ['cache_wsdl' => WSDL_CACHE_NONE]);
$server->setObject(new RpcEncodedCatalog());
$catalog = (object) ['product' => [
    (object) ['name' => 'pen', 'sku' => 7],
    (object) ['sku' => 11, 'name' => 'book'],
]];
foreach ([SOAP_1_1, SOAP_1_2] as $version) {
    $client = new RpcEncodedLoopbackClient($wsdl, $server, $version);
    $result = $client->Lookup($catalog, [2, '4', 8]);
    echo json_encode($result, JSON_THROW_ON_ERROR), "\n";
    $request = $client->__getLastRequest();
    var_dump((bool) preg_match('/xsi:type="[^"]*:ProductList"/', $request));
    $arrayType = $version === SOAP_1_1
        ? 'SOAP-ENC:arrayType="xsd:int[3]"'
        : 'enc:itemType="xsd:int" enc:arraySize="3"';
    var_dump(str_contains($request, $arrayType));
    echo $request, $client->__getLastResponse();
}
"#)
        .with_script()
        .fixture("soap/rpc_encoded.wsdl", include_bytes!("../../../../tests/cases/soap/rpc_encoded.wsdl"))
        .check(r#"{"catalog":{"product":[{"sku":7,"name":"pen"},{"sku":11,"name":"book"}]},"quantities":[2,4,8]}
bool(true)
bool(true)
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:rpc-encoded" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:Lookup><catalog xsi:type="ns1:ProductList"><product xsi:type="ns1:Product"><sku xsi:type="xsd:int">7</sku><name xsi:type="xsd:string">pen</name></product><product xsi:type="ns1:Product"><sku xsi:type="xsd:int">11</sku><name xsi:type="xsd:string">book</name></product></catalog><quantities SOAP-ENC:arrayType="xsd:int[3]" xsi:type="ns1:IntArray"><item xsi:type="xsd:int">2</item><item xsi:type="xsd:int">4</item><item xsi:type="xsd:int">8</item></quantities></ns1:Lookup></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:rpc-encoded" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:LookupResponse><catalog xsi:type="ns1:ProductList"><product xsi:type="ns1:Product"><sku xsi:type="xsd:int">7</sku><name xsi:type="xsd:string">pen</name></product><product xsi:type="ns1:Product"><sku xsi:type="xsd:int">11</sku><name xsi:type="xsd:string">book</name></product></catalog><quantities SOAP-ENC:arrayType="xsd:int[3]" xsi:type="ns1:IntArray"><item xsi:type="xsd:int">2</item><item xsi:type="xsd:int">4</item><item xsi:type="xsd:int">8</item></quantities></ns1:LookupResponse></SOAP-ENV:Body></SOAP-ENV:Envelope>
{"catalog":{"product":[{"sku":7,"name":"pen"},{"sku":11,"name":"book"}]},"quantities":[2,4,8]}
bool(true)
bool(true)
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:ns1="urn:rpc-encoded" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:enc="http://www.w3.org/2003/05/soap-encoding"><env:Body><ns1:Lookup env:encodingStyle="http://www.w3.org/2003/05/soap-encoding"><catalog xsi:type="ns1:ProductList"><product xsi:type="ns1:Product"><sku xsi:type="xsd:int">7</sku><name xsi:type="xsd:string">pen</name></product><product xsi:type="ns1:Product"><sku xsi:type="xsd:int">11</sku><name xsi:type="xsd:string">book</name></product></catalog><quantities enc:itemType="xsd:int" enc:arraySize="3" xsi:type="ns1:IntArray"><item xsi:type="xsd:int">2</item><item xsi:type="xsd:int">4</item><item xsi:type="xsd:int">8</item></quantities></ns1:Lookup></env:Body></env:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:ns1="urn:rpc-encoded" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:enc="http://www.w3.org/2003/05/soap-encoding"><env:Body><ns1:LookupResponse env:encodingStyle="http://www.w3.org/2003/05/soap-encoding"><catalog xsi:type="ns1:ProductList"><product xsi:type="ns1:Product"><sku xsi:type="xsd:int">7</sku><name xsi:type="xsd:string">pen</name></product><product xsi:type="ns1:Product"><sku xsi:type="xsd:int">11</sku><name xsi:type="xsd:string">book</name></product></catalog><quantities enc:itemType="xsd:int" enc:arraySize="3" xsi:type="ns1:IntArray"><item xsi:type="xsd:int">2</item><item xsi:type="xsd:int">4</item><item xsi:type="xsd:int">8</item></quantities></ns1:LookupResponse></env:Body></env:Envelope>
"#.as_bytes(), 0);
}
