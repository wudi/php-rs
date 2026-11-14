<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY text 'hello "world" ] >'>
<!-- between declarations -->
<!ENTITY image PUBLIC "-//Example//Image" "image.gif" NDATA gif>
<!NOTATION gif SYSTEM "viewgif">
<!ELEMENT root EMPTY>
]>
<root/>
XML;
$legacy = new DOMDocument;
$legacy->loadXML($xml);
$modern = Dom\XMLDocument::createFromString($xml);
foreach ([$legacy, $modern] as $document) {
    $doctype = $document->doctype;
    var_dump($doctype->internalSubset, $doctype->entities->length);
    foreach (['text', 'image'] as $name) {
        $entity = $doctype->entities->getNamedItem($name);
        var_dump($entity->nodeName, $entity->publicId, $entity->systemId, $entity->notationName);
        if ($name === 'image' && $document instanceof Dom\XMLDocument) {
            var_dump($entity->baseURI === $document->documentURI . 'image.gif');
        }
    }
    echo $document->saveXML(), "\n";
}
var_dump(simplexml_load_string($xml)->getName());
