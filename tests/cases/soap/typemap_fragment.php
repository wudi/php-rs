<?php
// requires: soap

function inspectBookXml(string $xml): string {
    echo $xml, "\n";
    return 'Book';
}
class BookFragmentClient extends SoapClient {
    public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
        return <<<'XML'
<env:Envelope xmlns:env="http://schemas.xmlsoap.org/soap/envelope/" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:b="urn:books" xmlns:q="urn:inventory" xmlns:unused="urn:unused">
  <env:Body>
    <BookResponse><result xsi:type="b:book" xmlns:local="urn:local">
  <q:title local:category="Reference">Stock &amp; lists</q:title>
  <copies>12</copies>
</result></BookResponse>
  </env:Body>
</env:Envelope>
XML;
    }
}
$client = new BookFragmentClient(null, [
    'uri' => 'urn:books', 'location' => 'local',
    'typemap' => [['type_ns' => 'urn:books', 'type_name' => 'book', 'from_xml' => 'inspectBookXml']],
]);
var_dump($client->lookup());
