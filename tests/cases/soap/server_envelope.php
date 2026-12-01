<?php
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
