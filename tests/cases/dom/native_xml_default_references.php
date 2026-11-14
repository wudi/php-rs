<?php
// requires: dom simplexml

foreach ([0, LIBXML_DTDATTR] as $flags) {
    $xml = <<<'XML'
<!DOCTYPE r [
<!ENTITY e "hello">
<!ATTLIST r a CDATA "x&amp;y" b CDATA "x&#38;y" c CDATA "&lt;&gt;&apos;&quot;" d CDATA "pre&e;post" w NMTOKENS "  a &#32; b  ">
]>
<r/>
XML;
    $doc = new DOMDocument;
    $doc->loadXML($xml, $flags);
    $modern = Dom\XMLDocument::createFromString($xml, $flags);
    foreach ([$doc, $modern] as $document) {
        var_dump($document->doctype->internalSubset);
        foreach (['a', 'b', 'c', 'd', 'w'] as $name) {
            var_dump($document->documentElement->getAttribute($name));
        }
        if ($flags) {
            $attribute = $document->documentElement->getAttributeNode('d');
            foreach ($attribute->childNodes as $child) {
                var_dump($child->nodeType, $child->nodeName, $child->nodeValue);
            }
        }
        echo $document->saveXML(), "\n";
    }
    echo simplexml_load_string($xml, options: $flags)->asXML();
}
