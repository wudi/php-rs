<?php
// requires: dom
$input = '<!--before--><!DOCTYPE root [<!ENTITY name "value">]><root>&name;</root><!--after-->';
$modern = Dom\XMLDocument::createFromString($input);
$legacy = new DOMDocument();
$legacy->loadXML($input);
var_dump($modern->saveXML(), $legacy->saveXML());
