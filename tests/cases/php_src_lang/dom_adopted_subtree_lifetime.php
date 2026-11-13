<?php
$source = Dom\XMLDocument::createFromString(
    '<source xmlns:p="urn:example"><p:branch><p:leaf p:id="value"/></p:branch></source>'
);
$branch = $source->documentElement->firstChild;
$leaf = $branch->firstChild;
$attribute = $leaf->getAttributeNodeNS('urn:example', 'id');
$value = $attribute->firstChild;
$target = Dom\XMLDocument::createEmpty();
$target->appendChild($target->adoptNode($branch));
var_dump($leaf->ownerDocument === $target, $attribute->ownerDocument === $target);
unset($source, $branch, $leaf, $target);
var_dump($value->parentNode === $attribute, $attribute->namespaceURI, $attribute->prefix);
unset($attribute);
var_dump($value->data, $value->parentNode->ownerElement->namespaceURI);
