<?php
// requires: dom
foreach (['amp', 'lt', 'gt', 'quot', 'apos'] as $name) {
    for ($i = 0; $i < 3; $i++) {
        $ref = new DOMEntityReference($name);
        echo $ref->nodeName, ': ', $ref->textContent, "\n";
        var_dump($ref);
        unset($ref);
    }
}

$doc = new DOMDocument();
$doc->loadXML('<!DOCTYPE root [<!ENTITY shared "value">]><root/>');
$first = $doc->createEntityReference('shared');
$second = $doc->createEntityReference('shared');
echo $first->textContent, "\n";
unset($first);
echo $second->textContent, "\n";
$doc->documentElement->appendChild($second);
echo $doc->documentElement->textContent, "\n";
