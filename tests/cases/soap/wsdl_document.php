<?php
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
