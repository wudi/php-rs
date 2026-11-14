<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE p:root [
<!ENTITY image SYSTEM "image.gif" NDATA gif>
<!NOTATION gif SYSTEM "image/gif">
<!ATTLIST p:root p:key ID #IMPLIED ref IDREF #IMPLIED refs IDREFS #REQUIRED
                 token NMTOKEN #IMPLIED tokens NMTOKENS #IMPLIED
                 image ENTITY #IMPLIED images ENTITIES #IMPLIED>
<!ATTLIST item key ID #REQUIRED>
]>
<p:root xmlns:p="urn:test" p:key="  alpha  " ref="  alpha " refs=" alpha    omega  "
        token=" a " tokens="  one   two " image=" image " images=" image   image ">
  <item key="  omega "/><item key="    "/>
</p:root>
XML;

$legacy = new DOMDocument;
$legacy->loadXML($xml);
$modern = Dom\XMLDocument::createFromString($xml);
foreach ([$legacy, $modern] as $document) {
    var_dump($document->doctype->internalSubset);
    foreach (['alpha', 'omega', ''] as $id) {
        var_dump($document->getElementById($id)?->nodeName);
    }
    foreach ($document->documentElement->attributes as $attribute) {
        if ($attribute->namespaceURI === 'http://www.w3.org/2000/xmlns/') {
            continue;
        }
        var_dump($attribute->localName, $attribute->value, $attribute->isId());
    }
    var_dump($document->documentElement->lastElementChild->getAttributeNode('key')->isId());
    echo $document->saveXML(), "\n";
}
echo simplexml_load_string($xml)->asXML();

libxml_use_internal_errors(true);
$legacy->loadXML('<!DOCTYPE root [<!ATTLIST root key ID #IMPLIED>]><root key="alpha"><item xml:id="alpha"/></root>');
var_dump($legacy->getElementById('alpha')?->nodeName, $legacy->documentElement->firstChild->getAttributeNode('xml:id')->isId());
foreach (libxml_get_errors() as $error) {
    var_dump($error->code);
}
libxml_clear_errors();
