<?php
// requires: soap

function encodeText($text) { echo 'callback:', $text, "\n"; return '<text>converted</text>'; }
class Capture extends SoapClient {
    public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string { echo $request; return ''; }
}
$typemap = [['type_name' => 'string', 'type_ns' => XSD_NAMESPACE, 'to_xml' => 'encodeText']];
$client = new Capture(null, ['uri' => 'urn:file', 'location' => 'local', 'typemap' => $typemap]);
$client->put('data');
$client->put(new SoapVar('explicit', XSD_STRING));
$client->__soapCall('put', ['data'], null, new SoapHeader('urn:file', 'head', new SoapVar('meta', XSD_STRING), true));
