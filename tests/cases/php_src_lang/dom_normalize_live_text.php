<?php
// requires: dom
$doc = Dom\XMLDocument::createFromString('<root/>');
$element = $doc->documentElement;
$first = $element->appendChild($doc->createTextNode('first'));
$second = $element->appendChild($doc->createTextNode('second'));
$element->normalize();
var_dump($element->childNodes->length, $first->data, $second->data, $second->parentNode);
