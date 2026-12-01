<?php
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
