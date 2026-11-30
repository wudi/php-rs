<?php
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
