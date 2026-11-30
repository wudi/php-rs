<?php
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
