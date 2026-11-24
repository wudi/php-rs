<?php
// requires: dom

function doc(string $subset): DOMDocument {
    $doc = new DOMDocument;
    $doc->loadXML('<!DOCTYPE root [' . $subset . ']><root/>');
    return $doc;
}

$a = doc('<!ENTITY bar "<bar>x</bar>"><!ENTITY foo "<foo/>"><!NOTATION n SYSTEM "t.dtd">');
$b = doc('<!ENTITY bar "<bar>y</bar>"><!ENTITY foo "<foo2/>"><!NOTATION m SYSTEM "t.dtd">');

// Entity declarations compare names and IDs, not replacement text.
var_dump($a->doctype->entities->getNamedItem('bar')->isEqualNode($b->doctype->entities->getNamedItem('bar')));
var_dump($a->doctype->entities->getNamedItem('foo')->isEqualNode($b->doctype->entities->getNamedItem('foo')));
var_dump($a->doctype->entities->getNamedItem('foo')->isEqualNode($b->doctype->entities->getNamedItem('bar')));
// Notations compare names too.
var_dump($a->doctype->notations->getNamedItem('n')->isEqualNode($b->doctype->notations->getNamedItem('m')));
