<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY greeting "hello">
<!ENTITY message '<item id="id"><p:label xmlns:p="urn:label" p:name="label">&greeting;</p:label></item><!--comment--><?pi data?><![CDATA[raw]]>'>
<!ATTLIST item id ID #IMPLIED>
]>
<root xmlns:p="urn:outer">&message;&message;</root>
XML;

$legacy = new DOMDocument;
$legacy->loadXML($xml);
$modern = Dom\XMLDocument::createFromString($xml);
foreach ([$legacy, $modern] as $document) {
    $root = $document->documentElement;
    $entity = $root->firstChild->firstChild;
    var_dump($root->textContent, $entity === $root->lastChild->firstChild);
    var_dump($document->getElementById('id') === $entity->firstChild);
    foreach ($entity->childNodes as $child) {
        var_dump($child->nodeName, $child->getLineNo(), $child->parentNode === $entity);
        echo $document->saveXML($child), "\n";
    }
    $label = $entity->firstChild->firstChild;
    var_dump($label->namespaceURI, $label->getAttributeNS('urn:label', 'name'));
    echo $document->saveXML(), "\n";
}
$simple = simplexml_load_string($xml);
var_dump((string) $simple);
echo $simple->asXML();
