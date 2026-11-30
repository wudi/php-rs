<?php
// requires: soap

$server = new SoapServer(null, ['uri' => 'urn:math']);
$server->setObject(new stdClass());
$server->handle(<<<'XML'
<env:Envelope xmlns:env="http://www.w3.org/2003/05/soap-envelope">
    <env:Body><unknownMethod/></env:Body>
</env:Envelope>
XML);
echo "script continued\n";
