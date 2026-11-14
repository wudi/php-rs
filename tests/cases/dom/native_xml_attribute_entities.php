<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY greeting 'héllo world'>
<!ENTITY empty ''>
]>
<root xmlns:p="urn:example" single="&greeting;"
      p:mixed="first
&greeting;&#10;&amp;&empty;last" plain="&#65;&amp;">
    &greeting;
</root>
XML;

$legacy = new DOMDocument;
$legacy->loadXML($xml);
$modern = Dom\XMLDocument::createFromString($xml);
foreach ([$legacy, $modern] as $document) {
    $root = $document->documentElement;
    foreach (['single', 'p:mixed', 'plain'] as $name) {
        $attribute = $root->getAttributeNode($name);
        var_dump($attribute->value, $attribute->childNodes->length);
        foreach ($attribute->childNodes as $child) {
            var_dump($child->nodeType, $child->nodeName, $child->nodeValue, $child->getLineNo());
            if ($child->nodeType === XML_ENTITY_REF_NODE) {
                var_dump($child->firstChild?->firstChild?->nodeValue);
            }
        }
    }
    echo $document->saveXML(), "\n";
}
$simple = simplexml_load_string($xml);
var_dump((string) $simple['single'], (string) $simple->attributes('urn:example')['mixed']);
echo $simple->asXML();
