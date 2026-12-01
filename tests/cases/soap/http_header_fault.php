<?php
// requires: soap

if (PHP_SAPI === 'cli-server') {
    class HeaderService {
        function emptyBody(): void {}

        function check(string $value): SoapHeader|SoapFault {
            if ($value === 'ok') {
                return new SoapHeader('urn:headers', 'accepted', 'ready');
            }
            return new SoapFault('Client', 'Invalid header', null, null, null,
                new SoapHeader('urn:headers', 'checkFault', 'Use a supported value'));
        }
    }

    $server = new SoapServer(getenv('SOAP_TEST_WSDL'), [
        'soap_version' => SOAP_1_2, 'cache_wsdl' => WSDL_CACHE_NONE,
    ]);
    $server->setClass(HeaderService::class);
    if ($_SERVER['REQUEST_URI'] === '/explicit') {
        $server->handle(file_get_contents('php://input'));
    } else {
        $server->handle();
    }
    return;
}

$wsdl = tempnam(sys_get_temp_dir(), 'soap-header-wsdl');
file_put_contents($wsdl, <<<'XML'
<definitions xmlns="http://schemas.xmlsoap.org/wsdl/" xmlns:tns="urn:headers"
             xmlns:xsd="http://www.w3.org/2001/XMLSchema"
             xmlns:s="http://schemas.xmlsoap.org/wsdl/soap12/" targetNamespace="urn:headers">
  <types><xsd:schema targetNamespace="urn:headers">
    <xsd:element name="check" type="xsd:string"/>
    <xsd:element name="accepted" type="xsd:string"/>
    <xsd:element name="checkFault" type="xsd:string"/>
  </xsd:schema></types>
  <message name="Empty"/>
  <message name="Check"><part name="check" element="tns:check"/></message>
  <message name="Accepted"><part name="accepted" element="tns:accepted"/></message>
  <message name="CheckFault"><part name="checkFault" element="tns:checkFault"/></message>
  <portType name="HeaderPort"><operation name="emptyBody">
    <input message="tns:Empty"/><output message="tns:Empty"/>
  </operation></portType>
  <binding name="HeaderBinding" type="tns:HeaderPort">
    <s:binding style="document" transport="http://schemas.xmlsoap.org/soap/http"/>
    <operation name="emptyBody"><s:operation soapAction="urn:empty"/>
      <input><s:body use="literal"/>
        <s:header message="tns:Check" part="check" use="literal">
          <s:headerfault message="tns:CheckFault" part="checkFault" use="literal"/>
        </s:header>
      </input>
      <output><s:body use="literal"/><s:header message="tns:Accepted" part="accepted" use="literal"/></output>
    </operation>
  </binding>
  <service name="HeaderService"><port name="HeaderPort" binding="tns:HeaderBinding">
    <s:address location="http://127.0.0.1/"/>
  </port></service>
</definitions>
XML);

$listener = stream_socket_server('tcp://127.0.0.1:0');
$address = stream_socket_get_name($listener, false);
fclose($listener);
$server = proc_open([PHP_BINARY, '-n', '-S', $address, __FILE__],
    [1 => ['pipe', 'w'], 2 => ['pipe', 'w']], $pipes, null, ['SOAP_TEST_WSDL' => $wsdl]);
try {
    for ($attempt = 0; $attempt < 80; $attempt++) {
        $socket = @stream_socket_client("tcp://$address", $errno, $error, 0.1);
        if ($socket !== false) {
            fclose($socket);
            break;
        }
        usleep(25000);
    }
    if ($socket === false) {
        throw new RuntimeException('Unable to connect to the local SOAP server');
    }

    $call = static function (string $xml, string $path = '/') use ($address): void {
        $reply = file_get_contents("http://$address$path", false, stream_context_create(['http' => [
            'method' => 'POST',
            'header' => 'Content-Type: application/soap+xml',
            'content' => $xml,
            'ignore_errors' => true,
            'timeout' => 3,
        ]]));
        echo explode(' ', http_get_last_response_headers()[0])[1], "\n", $reply;
    };
    $envelope = '<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope" xmlns:t="urn:headers">';
    foreach (['ok', 'bad'] as $value) {
        $call('<?xml version="1.0" encoding="UTF8"?>' . $envelope
            . "<env:Header><t:check env:mustUnderstand=\"1\">$value</t:check></env:Header><env:Body/></env:Envelope>");
    }
    $call('<!DOCTYPE env:Envelope [<!ELEMENT env:Envelope ANY>]>' . $envelope . '<env:Body/></env:Envelope>', '/explicit');
    foreach (['Envelope', 'DOC'] as $declaration) {
        $call("<!DOCTYPE $declaration [<!ELEMENT Envelope ANY>]>"
            . '<Envelope xmlns="http://schemas.xmlsoap.org/soap/envelope/"><Body/></Envelope>', '/explicit');
    }
} finally {
    proc_terminate($server);
    foreach ($pipes as $pipe) {
        fclose($pipe);
    }
    proc_close($server);
    unlink($wsdl);
}
