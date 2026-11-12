<?php
// requires: dom
$doc = new DOMDocument();
$doc->loadXML('<root xmlns:a="urn:a" a:test="one" test="two"/>');
$root = $doc->documentElement;
foreach ($root->getAttributeNames() as $name) {
    var_dump($root->getAttributeNode($name)->nodeName);
}
var_dump($root->getAttributeNS('http://www.w3.org/2000/xmlns/', 'a'));
var_dump($root->hasAttributeNS('http://www.w3.org/2000/xmlns/', 'a'));
