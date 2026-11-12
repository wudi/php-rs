<?php
// requires: dom
$doc = new DOMDocument();
$doc->loadXML('<!DOCTYPE root [<!ENTITY word "hello">]><root>&word;<child/></root>');
var_dump($doc->getElementsByTagName('child')->length);
