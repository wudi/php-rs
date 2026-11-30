<?php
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
