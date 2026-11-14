<?php
// requires: dom simplexml

foreach ([
    '<!DOCTYPE root>',
    '<!DOCTYPE root SYSTEM "missing.dtd">',
    '<!DOCTYPE root PUBLIC "-//Example//DTD Test 1.0//EN" "missing.dtd">',
    "<!DOCTYPE root [\r\n  ] >",
    '<!DOCTYPE root SYSTEM "missing.dtd" []>',
    "<!DOCTYPE root [\n<!ELEMENT root ANY>\n<!ELEMENT p:child EMPTY>\n]>",
    "<!DOCTYPE root [<!-- a ] --><?p?><?q   abc ?>\n<!ELEMENT root ANY>\n<!--z\r\n-->]>",
    "<!DOCTYPE root [<?empty   ?><?data \r\n x ?>]>",
    "<!DOCTYPE root [<!ELEMENT root ( #PCDATA | a | p:b | c )*>\n<!ELEMENT a (#PCDATA)>\n<!ELEMENT c (#PCDATA)*>]>",
    '<!DOCTYPE root [<!ELEMENT root (p:a?,(b|c)+,d*)><!ELEMENT b (x|y?)+><!ELEMENT c (x?)+>]>',
] as $declaration) {
    $xml = "<!--before-->\n$declaration\n<!--after--><root/>";
    $legacy = new DOMDocument;
    $legacy->loadXML($xml);
    $modern = Dom\XMLDocument::createFromString($xml);
    foreach ([$legacy, $modern] as $document) {
        $doctype = $document->doctype;
        var_dump($doctype->name, $doctype->publicId, $doctype->systemId);
        if ($document instanceof DOMDocument) {
            var_dump($doctype->internalSubset);
        }
        var_dump($doctype->getLineNo(), $doctype->previousSibling->nodeName, $doctype->nextSibling->nodeName);
        echo $document->saveXml(), "\n";
    }
    var_dump(simplexml_load_string($xml)->getName());
}

$utf16 = "\xff\xfe" . pack('v*', ...array_values(unpack('C*',
    '<?xml version="1.0" encoding="UTF-16"?><!DOCTYPE root [<!ELEMENT root EMPTY>]><root/>'
)));
$modern = Dom\XMLDocument::createFromString($utf16);
var_dump($modern->doctype->name, $modern->charset, bin2hex($modern->saveXml()));
