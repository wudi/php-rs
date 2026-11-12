<?php
// requires: dom
foreach ([new DOMDocument(), Dom\XMLDocument::createEmpty()] as $doc) {
    $element = $doc->appendChild($doc->createElement('root'));
    $parent = $element->appendChild($doc->createElement('parent'));
    $text = $parent->appendChild($doc->createTextNode('old'));
    unset($parent);
    $element->textContent = '<b>&trade;</b>';
    var_dump($text->parentNode, $text->textContent, $element->textContent, $doc->saveXML($element));
}

$doc = new DOMDocument();
$doc->loadXML('<root><parent xmlns:p="urn:p"><p:child p:attribute="value"/></parent></root>');
$child = $doc->getElementsByTagNameNS('urn:p', 'child')->item(0);
$attribute = $child->getAttributeNodeNS('urn:p', 'attribute');
$doc->documentElement->textContent = '';
var_dump($child->parentNode, $child->namespaceURI, $attribute->namespaceURI, $attribute->value);
