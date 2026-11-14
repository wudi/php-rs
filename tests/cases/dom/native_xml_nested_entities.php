<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY inner ' A '>
<!ENTITY middle '[&inner;]'>
<!ENTITY outer 'a&amp;&middle;b'>
<!ATTLIST root fallback CDATA '&outer;'>
]>
<root attribute="&outer;">&outer;<child>&outer;</child></root>
XML;

$legacy = new DOMDocument;
$legacy->loadXML($xml, LIBXML_DTDATTR);
$modern = Dom\XMLDocument::createFromString($xml, LIBXML_DTDATTR);
foreach ([$legacy, $modern] as $document) {
    $root = $document->documentElement;
    $declaration = $root->firstChild->firstChild;
    var_dump($root->textContent, $root->getAttribute('attribute'), $root->getAttribute('fallback'),
        $declaration === $root->lastChild->firstChild->firstChild);
    foreach ($declaration->childNodes as $child) {
        var_dump($child->nodeType, $child->nodeName, $child->nodeValue, $child->getLineNo(),
            $child->parentNode->nodeName);
    }
    echo $document->saveXML(), "\n";
}
echo simplexml_load_string($xml, options: LIBXML_DTDATTR)->asXML();
