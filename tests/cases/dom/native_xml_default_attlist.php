<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE r [
<!ATTLIST r a CDATA "  first   value  " values NMTOKENS "  one     two "
            fixed CDATA #FIXED "from DTD" p:flag ( on | off ) "on"
            empty CDATA "">
]>
<r xmlns:p="urn:test" explicit="present" fixed="override"/>
XML;

foreach ([0, LIBXML_DTDATTR] as $flags) {
    $legacy = new DOMDocument;
    $legacy->loadXML($xml, $flags);
    $modern = Dom\XMLDocument::createFromString($xml, $flags);
    foreach ([$legacy, $modern] as $document) {
        $root = $document->documentElement;
        var_dump($document->doctype->internalSubset, $root->getAttribute('a'),
            $root->getAttribute('values'), $root->getAttribute('fixed'),
            $root->getAttributeNS('urn:test', 'flag'), $root->hasAttribute('empty'),
            $root->attributes->length);
        echo $document->saveXML(), "\n";
    }
    echo simplexml_load_string($xml, options: $flags)->asXML();
}
