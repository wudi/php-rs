<?php
// requires: dom

foreach ([
    '<!NOTATION n SYSTEM "view>gif].exe">',
    '<!NOTATION n PUBLIC "-//Example//Notation">',
    '<!NOTATION n PUBLIC "-//Example//Notation" "display.exe">',
    "<!NOTATION n SYSTEM 'a\"b'>",
] as $decl) {
    $source = "<!DOCTYPE root [<!--before-->$decl<!ELEMENT root EMPTY>]><root/>";
    $legacy = new DOMDocument;
    $legacy->loadXML($source);
    $modern = Dom\XMLDocument::createFromString($source);
    foreach ([$legacy, $modern] as $doc) {
        $map = $doc->doctype->notations;
        $notation = $map->getNamedItem('n');
        var_dump($map->length, $notation->nodeName);
        if ($doc instanceof DOMDocument) {
            var_dump($notation->publicId, $notation->systemId);
        }
        var_dump($doc->doctype->internalSubset);
        echo $doc->saveXML(), "\n";
    }
}
