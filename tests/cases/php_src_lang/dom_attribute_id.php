<?php
$doc = new DOMDocument;
$doc->loadXML('<!DOCTYPE root [<!ATTLIST root key ID #IMPLIED>]><root key="a" other="b"/>');
$root = $doc->documentElement;
$key = $root->getAttributeNode('key');
$other = $root->getAttributeNode('other');
var_dump($key->isId(), $other->isId());
$root->setIdAttributeNode($other, true);
var_dump($other->isId(), $doc->getElementById('b') === $root);
$root->setIdAttribute('key', false);
var_dump($key->isId(), $doc->getElementById('a'));
$root->removeAttributeNode($other);
var_dump($other->isId(), $doc->getElementById('b'));
