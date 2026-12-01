<?php
// requires: soap
class PartsInventory {
    public int $pings = 0;

    public function ping(): void {
        ++$this->pings;
    }

    public function otherMix(string $token, int $count): array {
        return ['accepted' => false, 'replyCode' => $count];
    }

    public function mix(string $token, ?int $count): array {
        return ['accepted' => $token === 'alpha', 'replyCode' => strlen($token) + $count];
    }
}

class PartsLoopbackClient extends SoapClient {
    public function __construct(string $wsdl, private SoapServer $server) {
        parent::__construct($wsdl, ['trace' => true, 'cache_wsdl' => WSDL_CACHE_NONE]);
    }

    public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
        ob_start();
        $this->server->handle($request);
        return ob_get_clean();
    }
}

$wsdl = __DIR__ . '/document_parts.wsdl';
$server = new SoapServer($wsdl, ['cache_wsdl' => WSDL_CACHE_NONE]);
$implementation = new PartsInventory();
$server->setObject($implementation);
$client = new PartsLoopbackClient($wsdl, $server);
var_dump($client->__getFunctions(), $client->__getTypes());
var_dump($client->ping(), $implementation->pings);
echo $client->__getLastRequest(), $client->__getLastResponse();
$result = $client->mix('alpha', 7);
var_dump($result);
echo $client->__getLastRequest(), $client->__getLastResponse();
var_dump($client->mix('', null));
echo $client->__getLastRequest(), $client->__getLastResponse();
