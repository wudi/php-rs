<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY greeting 'h&#233;llo &#x1F600;'>
<!ENTITY unused '&#60;child/>'>
<!ATTLIST root fallback CDATA '&greeting;'>
]>
<root explicit="&greeting;">&greeting;</root>
XML;

foreach ([0, LIBXML_DTDATTR] as $flags) {
    $legacy = new DOMDocument;
    $legacy->loadXML($xml, $flags);
    $modern = Dom\XMLDocument::createFromString($xml, $flags);
    foreach ([$legacy, $modern] as $document) {
        $root = $document->documentElement;
        var_dump($document->doctype->internalSubset, $root->textContent,
            $root->firstChild->firstChild->firstChild->nodeValue,
            $root->getAttribute('explicit'), $root->getAttribute('fallback'));
        echo $document->saveXML(), "\n";
    }
    echo simplexml_load_string($xml, options: $flags)->asXML();
}
