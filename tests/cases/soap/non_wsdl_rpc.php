<?php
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
