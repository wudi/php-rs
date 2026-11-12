<?php
// requires: dom
$doc = new DOMDocument();
$doc->loadXML('<root xmlns:p="urn:p"><p:item>A</p:item><p:item>B</p:item></root>');
$xpath = new DOMXPath($doc);
$xpath->registerNamespace('cb', 'urn:callbacks');
$xpath->registerPhpFunctionNS('urn:callbacks', 'keep', function () use ($xpath) {
    return $xpath->query('/root/p:item')->length === 2;
});
var_dump($xpath->query('/root/p:item[cb:keep() and position() = last()]')->item(0)->textContent);

$xpath->registerPhpFunctionNS('urn:callbacks', 'foreign', function () {
    $foreign = new DOMDocument();
    $foreign->loadXML('<foreign><child>owned</child></foreign>');
    return $foreign->documentElement;
});
$child = $xpath->query('cb:foreign()/child')->item(0);
var_dump($child->ownerDocument->saveXML($child));

$modern = Dom\XMLDocument::createFromString('<root xmlns:p="urn:p"/>');
$xpath = new Dom\XPath($modern);
$xpath->registerNamespace('cb', 'urn:callbacks');
$xpath->registerPhpFunctionNS('urn:callbacks', 'inspect', function ($namespaces) {
    return $namespaces[0]::class . ' ' . $namespaces[0]->nodeName;
});
var_dump($xpath->evaluate('cb:inspect(namespace::*)'));
