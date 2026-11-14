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

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY nested '<item id="id" explicit="explicit"/>'>
<!ENTITY message '<wrapper>&nested;<item label="override"/></wrapper>'>
<!ATTLIST item id ID #IMPLIED label CDATA "default">
]>
<root>&message;&message;</root>
XML;

foreach ([0, LIBXML_DTDATTR] as $flags) {
    $legacy = new DOMDocument;
    $legacy->loadXML($xml, $flags);
    $modern = Dom\XMLDocument::createFromString($xml, $flags);
    foreach ([$legacy, $modern] as $document) {
        $wrapper = $document->documentElement->firstChild->firstChild->firstChild;
        $item = $wrapper->firstChild->firstChild->firstChild;
        var_dump($document->getElementById('id') === $item);
        echo $document->saveXML($wrapper), "\n";
        echo $document->saveXML($item), "\n";
    }
}

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY item '<item/>'>
<!ENTITY wrapper '<wrapper xmlns="urn:inner">&item;</wrapper>'>
]>
<root>&item;<left xmlns="urn:left">&item;</left><right xmlns="urn:right">&wrapper;</right></root>
XML;

$legacy = new DOMDocument;
$legacy->loadXML($xml);
$modern = Dom\XMLDocument::createFromString($xml);
foreach ([$legacy, $modern] as $document) {
    $root = $document->documentElement;
    $declaration = $root->firstChild->firstChild;
    $leftRef = $root->firstElementChild->firstChild;
    $wrapper = $root->lastElementChild->firstChild->firstChild->firstChild;
    var_dump($declaration === $leftRef->firstChild);
    var_dump($declaration === $wrapper->firstChild->firstChild);
    var_dump($wrapper->namespaceURI, $declaration->firstChild->namespaceURI);
    echo $document->saveXML($declaration->firstChild), "\n";
    echo $document->saveXML($wrapper), "\n";
}
