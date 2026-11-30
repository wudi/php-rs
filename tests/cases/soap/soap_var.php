<?php
// requires: soap

class CaptureClient extends SoapClient {
    public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
        echo $request;
        return '';
    }
}
$client = new CaptureClient(null, ['location' => 'local', 'uri' => 'urn:quote']);
$client->quote(
    new SoapVar('007', XSD_INT),
    new SoapVar(7, XSD_STRING),
    new SoapVar('3.25', XSD_DOUBLE),
    new SoapVar(0, XSD_BOOLEAN),
    new SoapVar("A\x00B", XSD_BASE64BINARY),
    new SoapVar("A\x00B", XSD_HEXBINARY),
    new SoapVar("A\tB", XSD_NORMALIZEDSTRING),
    new SoapVar(" A\t B ", XSD_TOKEN),
    new SoapVar(null, XSD_INT),
    new SoapVar("2026-11-28", XSD_DATE, null, null, 'billingDate', 'urn:customer'),
);
$client->withNames(
    new SoapVar('scalar', XSD_STRING, null, null, 'explicit', 'urn:customer'),
    new SoapParam(new SoapVar('parameter', XSD_STRING, null, null, 'explicit', 'urn:customer'), 'soapParam'),
    new SoapVar([
        'member' => new SoapVar('named child', XSD_STRING, null, null, 'explicit', 'urn:customer'),
        new SoapVar('numeric child', XSD_STRING, null, null, 'explicit', 'urn:customer'),
    ], SOAP_ENC_OBJECT, 'Customer', 'urn:customer'),
    [new SoapVar('array item', XSD_STRING, null, null, 'explicit', 'urn:customer')],
);

class BinaryEndpoint {
    public function transcode(string $data): SoapVar {
        return new SoapVar($data, XSD_HEXBINARY);
    }
}
class BinaryClient extends SoapClient {
    public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
        $server = new SoapServer(null, ['uri' => 'urn:binary']);
        $server->setObject(new BinaryEndpoint());
        ob_start();
        $server->handle($request);
        return ob_get_clean();
    }
}
$binaryClient = new BinaryClient(null, ['location' => 'local', 'uri' => 'urn:binary']);
echo bin2hex($binaryClient->transcode(new SoapVar("A\x00\xFF", XSD_BASE64BINARY))), "\n";
