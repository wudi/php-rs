<?php
// requires: soap simplexml

$wsdl = <<<'WSDL'
<definitions xmlns="http://schemas.xmlsoap.org/wsdl/" xmlns:tns="urn:catalog" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:soap="http://schemas.xmlsoap.org/wsdl/soap/" targetNamespace="urn:catalog">
  <types><xsd:schema targetNamespace="urn:catalog">
    <xsd:complexType name="book"><xsd:sequence><xsd:element name="title" type="xsd:string"/><xsd:element name="copies" type="xsd:int"/></xsd:sequence></xsd:complexType>
  </xsd:schema></types>
  <message name="UpdateInput"><part name="book" type="tns:book"/></message>
  <message name="UpdateOutput"><part name="book" type="tns:book"/></message>
  <portType name="Catalog"><operation name="update"><input message="tns:UpdateInput"/><output message="tns:UpdateOutput"/></operation></portType>
  <binding name="CatalogBinding" type="tns:Catalog"><soap:binding style="rpc" transport="http://schemas.xmlsoap.org/soap/http"/>
    <operation name="update"><soap:operation soapAction="urn:catalog#update"/><input><soap:body use="encoded" namespace="urn:catalog" encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"/></input><output><soap:body use="encoded" namespace="urn:catalog" encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"/></output>
    </operation>
  </binding>
  <service name="CatalogService"><port name="CatalogPort" binding="tns:CatalogBinding"><soap:address location="local"/></port></service>
</definitions>
WSDL;
$path = tempnam(sys_get_temp_dir(), 'php-rs-typemap-');
file_put_contents($path, $wsdl);

class Book { public function __construct(public string $title, public int $copies) {} }
function book_to_xml(Book $book): string {
    if ($book->title === 'fail-to') throw new SoapFault('Client', 'to_xml callback failed');
    return '<book><title>' . htmlspecialchars($book->title, ENT_XML1) . '</title><copies>' . ($book->copies * 2) . '</copies></book>';
}
function book_from_xml(string $source): Book {
    $xml = simplexml_load_string($source);
    if ((string) $xml->title === 'fail-from') throw new SoapFault('Client', 'from_xml callback failed');
    return new Book((string) $xml->title, intdiv((int) $xml->copies, 2));
}
$typemap = [['type_name' => 'book', 'type_ns' => 'urn:catalog', 'to_xml' => static fn(Book $book) => book_to_xml($book), 'from_xml' => 'book_from_xml']];

class Catalog { public function update(Book $book): Book { $book->copies++; return $book; } }
try {
    $server = new SoapServer($path, ['cache_wsdl' => WSDL_CACHE_NONE, 'typemap' => $typemap]);
    $server->setObject(new Catalog());
    class DirectClient extends SoapClient {
        public SoapServer $server;
        public function __doRequest(string $request, string $location, string $action, int $version, bool $oneWay = false, ?string $uriParserClass = null): string {
            ob_start(); $this->server->handle($request); return ob_get_clean();
        }
    }
    $client = new DirectClient($path, ['cache_wsdl' => WSDL_CACHE_NONE, 'location' => 'local', 'typemap' => $typemap]);
    $client->server = $server;
    $book = $client->update(new Book('Stock & lists', 5));
    echo $book->title, '|', $book->copies, '|', get_class($book), "\n";
    foreach (['fail-to', 'fail-from'] as $title) {
        try { $client->update(new Book($title, 1)); } catch (SoapFault $e) { echo $title, '|', $e->faultcode, '|', $e->getMessage(), "\n"; }
    }
    
} finally {
    unlink($path);
}
