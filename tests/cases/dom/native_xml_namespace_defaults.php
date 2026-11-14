<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE r [
<!ATTLIST r xmlns CDATA "urn:root" xmlns:p CDATA "urn:p" xmlns:q CDATA #FIXED "urn:q" p:tag CDATA "default">
<!ATTLIST child xmlns CDATA "" xmlns:p CDATA "urn:child">
]>
<r xmlns:x="urn:x" explicit="one" xmlns:q="urn:explicit"><p:item/><child><p:item/></child></r>
XML;
foreach ([0, LIBXML_DTDATTR] as $flags) {
    $legacy = new DOMDocument;
    $legacy->loadXML($xml, $flags);
    $modern = Dom\XMLDocument::createFromString($xml, $flags);
    foreach ([$legacy, $modern] as $doc) {
        $r = $doc->documentElement;
        var_dump($r->namespaceURI, $r->firstChild->namespaceURI, $r->lastChild->namespaceURI, $r->lastChild->firstChild->namespaceURI);
        echo $doc->saveXML(), "\n";
    }
    echo simplexml_load_string($xml, options: $flags)->asXML();
}
