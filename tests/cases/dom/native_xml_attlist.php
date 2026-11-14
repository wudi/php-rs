<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!ATTLIST root first CDATA #IMPLIED p:second CDATA #REQUIRED>
<!ELEMENT root (p:child)>
<!-- between declarations -->
<!ATTLIST p:child third CDATA #IMPLIED>
<!ELEMENT p:child EMPTY>
]>
<root xmlns:p="urn:example" p:second="a  b"><p:child third="  c  "/></root>
XML;

$legacy = new DOMDocument;
$legacy->loadXML($xml);
$modern = Dom\XMLDocument::createFromString($xml);
foreach ([$legacy, $modern] as $document) {
    $root = $document->documentElement;
    var_dump($document->doctype->internalSubset, $root->hasAttribute('first'),
        $root->getAttributeNS('urn:example', 'second'), $root->firstChild->getAttribute('third'),
        $root->getLineNo());
    echo $document->saveXML(), "\n";
}
echo simplexml_load_string($xml)->asXML();

libxml_use_internal_errors(true);
$legacy->loadXML('<!DOCTYPE r [<!ATTLIST r xml:id CDATA #IMPLIED>]><r xml:id="value"/>');
foreach (libxml_get_errors() as $error) {
    var_dump($error->code);
}
libxml_clear_errors();

$legacy->loadXML('<r xml:space="invalid"/>');
foreach (libxml_get_errors() as $error) {
    var_dump($error->code);
}
libxml_clear_errors();
