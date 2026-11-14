<?php
// requires: dom

$doc = new DOMDocument;
$root = $doc->appendChild($doc->createElement('root'));
$root->appendChild($doc->createProcessingInstruction('omitted'));
$root->appendChild($doc->createProcessingInstruction('explicit', ''));
$root->appendChild(new DOMProcessingInstruction('constructed'));
echo $doc->saveXML();

foreach ([
    fn() => new DOMProcessingInstruction('invalid target'),
    fn() => Dom\XMLDocument::createEmpty()->createProcessingInstruction('target', 'a?>b'),
] as $create) {
    try {
        $create();
    } catch (DOMException $error) {
        var_dump($error->getCode(), $error->getMessage());
    }
}
