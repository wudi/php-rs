<?php
$doc = Dom\XMLDocument::createFromString(
    '<el xmlns="http://www.w3.org/1999/xhtml" xmlns:p="urn:test" MiXeD="case" p:key="value"/>'
);
$element = $doc->documentElement;
foreach (['MiXeD', 'mixed', 'p:key', 'key', "p:key\0ignored"] as $name) {
    var_dump(
        $element->getAttribute($name),
        $element->hasAttribute($name),
        $element->getAttributeNode($name)?->nodeName
    );
}
$element->removeAttribute('mixed');
var_dump($element->hasAttribute('MiXeD'));
$element->removeAttribute('MiXeD');
var_dump($element->hasAttribute('MiXeD'));
