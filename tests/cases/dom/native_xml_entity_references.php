<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY greeting 'héllo'>
<!ENTITY empty ''>
]>
<root>first
&greeting;
second&greeting;&empty;<child>&greeting;</child></root>
XML;

$legacy = new DOMDocument;
$legacy->loadXML($xml);
$modern = Dom\XMLDocument::createFromString($xml);
foreach ([$legacy, $modern] as $document) {
    $root = $document->documentElement;
    var_dump($root->textContent, $root->childNodes->length);
    foreach ($root->childNodes as $node) {
        var_dump($node->nodeType, $node->nodeName, $node->getLineNo(), $node->textContent);
        if ($node->nodeType === XML_ENTITY_REF_NODE) {
            $entity = $node->firstChild;
            var_dump($entity?->nodeName, $entity?->firstChild?->nodeValue);
        }
    }
    echo $document->saveXML(), "\n";
}
$simple = simplexml_load_string($xml);
var_dump((string) $simple, (string) $simple->child);
echo $simple->asXML();

libxml_use_internal_errors(true);
var_dump($legacy->loadXML("<!DOCTYPE root [<!ENTITY invalid 'a]]>b'>]><root>&invalid;</root>"));
foreach (libxml_get_errors() as $error) {
    var_dump($error->code);
}
libxml_clear_errors();
