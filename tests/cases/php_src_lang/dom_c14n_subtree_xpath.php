<?php
// requires: dom
$doc = new DOMDocument();
$doc->loadXML('<root xmlns:x="urn:x"><x:item a="b">text</x:item><other/></root>');
$item = $doc->getElementsByTagNameNS('urn:x', 'item')->item(0);
var_dump($doc->C14N(), $item->C14N());
var_dump($doc->C14N(false, false, [
    'query' => '//x:item | //x:item/@* | //x:item/text() | //x:item/namespace::*',
    'namespaces' => ['x' => 'urn:x'],
]));
