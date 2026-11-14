<?php
// requires: dom

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY gap ' spaced  value '>
<!ATTLIST root key ID #IMPLIED refs NMTOKENS #IMPLIED chars NMTOKENS #IMPLIED>
]>
<root key=" a &gap; &amp; b " refs=" &#32; a&#x9;  &gap;  &#10;b "
      chars=" &#32; a&#x9;   &#10;b "/>
XML;

$legacy = new DOMDocument;
$legacy->loadXML($xml);
$modern = Dom\XMLDocument::createFromString($xml);
foreach ([$legacy, $modern] as $document) {
    $root = $document->documentElement;
    foreach (['key', 'refs', 'chars'] as $name) {
        $attribute = $root->getAttributeNode($name);
        var_dump($attribute->value, $attribute->isId());
        foreach ($attribute->childNodes as $child) {
            var_dump($child->nodeType, $child->nodeName, $child->nodeValue);
        }
    }
    echo $document->saveXML(), "\n";
    $expanded = $root->getAttribute('key');
    $lexical = 'a &gap; &#38; b';
    foreach ([$expanded, $lexical] as $key) {
        var_dump($document->getElementById($key)?->nodeName);
    }
    $root->appendChild($document->createElement('child'));
    foreach ([$expanded, $lexical] as $key) {
        var_dump($document->getElementById($key)?->nodeName);
    }
}
