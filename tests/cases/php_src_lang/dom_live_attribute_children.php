<?php
// requires: dom
$doc = new DOMDocument();
$doc->loadXML('<!DOCTYPE root [<!ENTITY e "X">]><root a="left&e;right"/>');
$element = $doc->documentElement;
$attribute = $element->getAttributeNode('a');
$last = $attribute->lastChild;
$element->setAttribute('a', 'new');
var_dump($last->parentNode, $last->textContent, $attribute->value);

$doc->loadXML('<!DOCTYPE root [<!ENTITY e "X">]><root a="left&e;right"/>');
$element = $doc->documentElement;
$last = $element->getAttributeNode('a')->lastChild;
var_dump($element->removeAttribute('a'), $last->parentNode, $last->textContent);
