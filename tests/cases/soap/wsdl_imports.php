<?php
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
