#[cfg(feature = "ext-soap")]
#[test]
fn missing_method() {
    super::assert_php(
        r#"<?php
// requires: soap

$server = new SoapServer(null, ['uri' => 'urn:math']);
$server->setObject(new stdClass());
$server->handle(<<<'XML'
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope">
    <env:Body><unknownMethod/></env:Body>
</env:Envelope>
XML);
echo "script continued\n";
"#,
        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<env:Envelope xmlns:env=\"http://www.w3.org/2003/05/soap-envelope\"><env:Body><env:Fault><env:Code><env:Value>env:Receiver</env:Value></env:Code><env:Reason><env:Text xml:lang=\"en\">Function 'unknownMethod' doesn't exist</env:Text></env:Reason></env:Fault></env:Body></env:Envelope>\n",
        255,
    );
}

#[cfg(feature = "ext-soap")]
#[test]
fn server_envelope() {
    super::assert_php(
        r#"<?php
// requires: soap

function checkEnvelope(): string {
    return 'accepted';
}

$server = new SoapServer(null, ['uri' => 'urn:service']);
$server->addFunction('checkEnvelope');
$envelope = '<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" '
    . 'xmlns:svc="urn:service" xmlns:meta="urn:metadata" meta:id="request">';
$body = '<env:Body><svc:checkEnvelope/></env:Body>';

ob_start();
$server->handle($envelope . '<env:Header meta:id="header"/>' . $body . '</env:Envelope>');
$server->handle($envelope . $body . '<meta:extra/></env:Envelope>');
echo "unexpected return\n";
"#,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:ns1="urn:service" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:enc="http://www.w3.org/2003/05/soap-encoding"><env:Body xmlns:rpc="http://www.w3.org/2003/05/soap-rpc"><ns1:checkEnvelopeResponse env:encodingStyle="http://www.w3.org/2003/05/soap-encoding"><rpc:result>return</rpc:result><return xsi:type="xsd:string">accepted</return></ns1:checkEnvelopeResponse></env:Body></env:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope"><env:Body><env:Fault><env:Code><env:Value>env:Sender</env:Value></env:Code><env:Reason><env:Text xml:lang="en">A SOAP 1.2 envelope can contain only Header and Body</env:Text></env:Reason></env:Fault></env:Body></env:Envelope>
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-soap")]
#[test]
fn soap_var() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:quote" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:ns2="urn:customer" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:quote><param0 xsi:type="xsd:int">7</param0><param1 xsi:type="xsd:string">7</param1><param2 xsi:type="xsd:double">3.25</param2><param3 xsi:type="xsd:boolean">false</param3><param4 xsi:type="xsd:base64Binary">QQBC</param4><param5 xsi:type="xsd:hexBinary">410042</param5><param6 xsi:type="xsd:normalizedString">A	B</param6><param7 xsi:type="xsd:token"> A	 B </param7><param8 xsi:nil="true"/><ns2:billingDate xsi:type="xsd:date">2026-11-28</ns2:billingDate></ns1:quote></SOAP-ENV:Body></SOAP-ENV:Envelope>
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:quote" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:ns2="urn:customer" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:withNames><ns2:explicit xsi:type="xsd:string">scalar</ns2:explicit><ns2:explicit xsi:type="xsd:string">parameter</ns2:explicit><param2 xsi:type="ns2:Customer"><ns2:member xsi:type="xsd:string">named child</ns2:member><ns2:explicit xsi:type="xsd:string">numeric child</ns2:explicit></param2><param3 SOAP-ENC:arrayType="xsd:string[1]" xsi:type="SOAP-ENC:Array"><ns2:item xsi:type="xsd:string">array item</ns2:item></param3></ns1:withNames></SOAP-ENV:Body></SOAP-ENV:Envelope>
4100ff
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-soap")]
#[test]
fn typemap_fragment() {
    super::assert_php(
        r#"<?php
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
"#,
        b"<result xmlns:local=\"urn:local\" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xmlns:q=\"urn:inventory\" xsi:type=\"b:book\"><q:title local:category=\"Reference\">Stock &amp; lists</q:title><copies>12</copies></result>\nstring(4) \"Book\"\n",
        0,
    );
}

#[cfg(feature = "ext-soap")]
#[test]
fn typemap_strings() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"callback:data
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:file" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:put><text xsi:type="xsd:string">converted</text></ns1:put></SOAP-ENV:Body></SOAP-ENV:Envelope>
callback:explicit
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:file" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Body><ns1:put><text xsi:type="xsd:string">converted</text></ns1:put></SOAP-ENV:Body></SOAP-ENV:Envelope>
callback:data
callback:meta
<?xml version="1.0" encoding="UTF-8"?>
<SOAP-ENV:Envelope xmlns:SOAP-ENV="http://schemas.xmlsoap.org/soap/envelope/" xmlns:ns1="urn:file" xmlns:xsd="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:SOAP-ENC="http://schemas.xmlsoap.org/soap/encoding/" SOAP-ENV:encodingStyle="http://schemas.xmlsoap.org/soap/encoding/"><SOAP-ENV:Header><ns1:head SOAP-ENV:mustUnderstand="1">converted</ns1:head></SOAP-ENV:Header><SOAP-ENV:Body><ns1:put><text xsi:type="xsd:string">converted</text></ns1:put></SOAP-ENV:Body></SOAP-ENV:Envelope>
"#.as_bytes(),
        0,
    );
}
