<?php
// requires: dom
$path = tempnam(sys_get_temp_dir(), 'dom-xinclude-');
file_put_contents($path, '<included/>');

$doc = new DOMDocument();
$doc->loadXML(
    '<root xmlns:xi="http://www.w3.org/2001/XInclude">'
    . '<xi:include href="file://' . htmlspecialchars($path, ENT_XML1) . '" xmlns:local="urn:test"/>'
    . '</root>'
);
$xpath = new DOMXPath($doc);
$include = $doc->documentElement->firstChild;
$attributeNamespace = clone $include->getAttributeNode('xmlns:local');
$xpathNamespace = $xpath->query('namespace::local', $include)->item(0);
$live = clone $xpathNamespace;
var_dump($attributeNamespace->nodeValue, $attributeNamespace->parentElement === $include);
var_dump($live->nodeName, $live->parentNode === $include, $live->isConnected);
var_dump($doc->contains($attributeNamespace), $doc->contains($live));

var_dump($doc->xinclude());
$detached = clone $xpathNamespace;
var_dump($detached->nodeName, $detached->nodeValue);
var_dump($detached->parentNode, $detached->parentElement, $detached->isConnected);
var_dump($doc->contains($detached));
unlink($path);
