<?php
$doc = Dom\HTMLDocument::createFromString('<!DOCTYPE html SYSTEM "example"><p>hi</p>', LIBXML_NOERROR);
$doc->body->append($doc->createProcessingInstruction('empty', ''));
$doc->body->append($doc->createProcessingInstruction('test', 'a & b'));
$xml = Dom\XMLDocument::createEmpty();
$doc->body->append($doc->importNode($xml->createCDATASection("a < b")));
echo $doc->saveXML(), "\n";
echo $doc->saveXML($doc->body), "\n";

$doc = Dom\HTMLDocument::createFromString(
    '<svg><foreignObject><p>x</p></foreignObject><g/></svg><math><mi>x</mi></math>',
    LIBXML_NOERROR,
);
echo $doc->saveXML(), "\n";
echo $doc->saveXML($doc->getElementsByTagName('svg')->item(0)), "\n";

$doc = Dom\HTMLDocument::createFromString(
    '<svg><use xlink:href="#a" xml:lang="en"/></svg>',
    LIBXML_NOERROR,
);
$node = $doc->createElementNS('urn:x', 'x:test');
$node->setAttributeNS('urn:y', 'y:a', 'v');
$node->append($doc->createElementNS('urn:x', 'x:child'));
$doc->body->append($node, $doc->createElementNS('urn:x', 'x:sibling'));
echo $doc->saveXML(), "\n";
echo $doc->saveXML($node), "\n";

$doc = Dom\HTMLDocument::createEmpty();
$node = $doc->appendChild($doc->createElement('x'));
$node->setAttributeNS('urn:a', 'a', 'one');
$node->setAttributeNS('urn:a', 'b', 'two');
$node->setAttributeNS('urn:b', 'ns1:c', 'three');
echo $doc->saveXML(), "\n";

$doc = Dom\HTMLDocument::createEmpty();
$outer = $doc->appendChild($doc->createElementNS('urn:shared', 'z:outer'));
$inner = $outer->appendChild($doc->createElementNS('urn:shared', 'a:inner'));
$inner->setAttributeNS('urn:shared', 'first', 'nearest');
$inner->setAttributeNS('urn:shared', 'z:second', 'preferred');
$outer->setAttributeNS('urn:shared', 'third', 'outer');
echo $doc->saveXML(), "\n";

$doc = Dom\HTMLDocument::createFromString('<p>é λ 😀</p>', LIBXML_NOERROR);
foreach (['UTF-16LE', 'UTF-16BE'] as $encoding) {
    $doc->charset = $encoding;
    echo bin2hex($doc->saveXML()), "\n";
    echo bin2hex($doc->saveXML($doc->body)), "\n";
}

foreach (['windows-1251' => 'Привет', 'windows-1252' => 'café €'] as $encoding => $text) {
    $doc = Dom\HTMLDocument::createFromString("<p>$text</p>", LIBXML_NOERROR);
    $doc->charset = $encoding;
    echo bin2hex($doc->saveXML()), "\n";
    echo bin2hex($doc->saveXML($doc->body)), "\n";
}

foreach (['ISO-8859-2' => 'Łódź', 'ISO-8859-15' => 'café €', 'KOI8-R' => 'Привет', 'IBM866' => 'Привет'] as $encoding => $text) {
    $doc = Dom\HTMLDocument::createFromString("<p>$text</p>", LIBXML_NOERROR);
    $doc->charset = $encoding;
    echo bin2hex($doc->saveXML()), "\n";
    echo bin2hex($doc->saveXML($doc->body)), "\n";
}

$xml = Dom\XMLDocument::createFromString('<root><div><b/></div><p>x<b><i/></b></p><!--end--></root>');
$xml->formatOutput = true;
echo $xml->saveXML(), "\n";
echo $xml->saveXML($xml->documentElement->firstElementChild), "\n";

$xml = Dom\XMLDocument::createFromString('<x xmlns:p="urn:x" p:a="v&amp;b" b="&#9;&#10;&#13;&lt;&gt;&quot;"/>');
$element = $xml->documentElement;
var_dump($xml->saveXML($element->getAttributeNodeNS('urn:x', 'a')));
var_dump($xml->saveXML($element->getAttributeNode('b')));
$attr = $xml->createAttributeNS('urn:detached', 'p:detached');
$attr->value = 'x & y';
var_dump($xml->saveXML($attr));

$doc = Dom\HTMLDocument::createEmpty();
$node = $doc->appendChild($doc->createElement('x'));
$node->setAttribute('a', '1');
$node->setAttributeNS('urn:p', 'p:early', '2');
$node->setAttributeNS('http://www.w3.org/2000/xmlns/', 'xmlns:p', 'urn:p');
$node->setAttributeNS('urn:p', 'p:late', '3');
echo $doc->saveXML(), "\n";

foreach (['http://www.w3.org/1999/xhtml', 'urn:conflict', ''] as $uri) {
    $doc = Dom\HTMLDocument::createEmpty();
    $node = $doc->appendChild($doc->createElement('x'));
    $node->setAttribute('before', '1');
    $node->setAttributeNS('http://www.w3.org/2000/xmlns/', 'xmlns', $uri);
    $node->setAttribute('after', '2');
    $node->append($doc->createElement('y'));
    echo $doc->saveXML(), "\n";
}
