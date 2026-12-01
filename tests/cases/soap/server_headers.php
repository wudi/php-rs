<?php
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
