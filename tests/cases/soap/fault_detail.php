<?php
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
