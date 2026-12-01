<?php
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
