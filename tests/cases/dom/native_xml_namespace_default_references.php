<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY uri "urn:entity">
<!ATTLIST root xmlns CDATA "urn:&#x72;oot"
               xmlns:p CDATA #FIXED "urn:a&amp;b"
               xmlns:q CDATA "&uri;"
               xmlns:t CDATA "urn:x&#9;y">
<!ATTLIST child xmlns:p CDATA "urn:&#99;hild">
]>
<root><p:item/><q:item/><t:item/><child><p:item/></child></root>
XML;

foreach ([0, LIBXML_DTDATTR] as $flags) {
    $legacy = new DOMDocument;
    $legacy->loadXML($xml, $flags);
    $modern = Dom\XMLDocument::createFromString($xml, $flags);
    foreach ([$legacy, $modern] as $document) {
        var_dump($document->doctype->internalSubset, $document->documentElement->namespaceURI);
        foreach ($document->documentElement->childNodes as $child) {
            var_dump($child->namespaceURI, $child->firstChild?->namespaceURI, $child->getLineNo());
        }
        echo $document->saveXML(), "\n";
    }
    echo simplexml_load_string($xml, options: $flags)->asXML();
}
