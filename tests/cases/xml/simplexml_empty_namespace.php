<?php
$root = new SimpleXMLElement('<doc xmlns="urn:root" xmlns:p="urn:old"/>');
$first = $root->addChild('p:plain', 'one', '');
$first->addChild('child', 'two');
$second = $root->addChild('clean', 'three', '');
$third = $root->addChild('q:bound', 'four', 'urn:other');
echo $root->asXML();
foreach ([$first, $second, $third] as $child) {
    var_dump($child->getName(), (string) $child);
}
