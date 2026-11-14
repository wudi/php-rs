<?php
// requires: dom simplexml

$documents = [
    '<!--before--><root id="A&amp;B"><child>é&amp;<![CDATA[<>]]></child><?data value?></root><!--after-->',
    '<?xml version="1.0" encoding="utf-8" standalone="no"?><root><child value="&#10;"/></root>',
    "<!--before\rcomment-->\n<root\r\n id=\"multiline\">\n  "
        ."<child>first\nsecond<![CDATA[third\r\nfourth]]></child>\n"
        ."  <?data foo\rbar?>\n</root>\n<!--after\ncomment-->",
];
foreach ($documents as $xml) {
    $doc = new DOMDocument();
    var_dump($doc->loadXML($xml), $doc->documentURI === getcwd().DIRECTORY_SEPARATOR);
    var_dump($doc->encoding, $doc->xmlStandalone, $doc->saveXML());
    var_dump($doc->documentElement->firstChild->getLineNo());
    foreach ([simplexml_load_string($xml), new SimpleXMLElement($xml)] as $sx) {
        $element = dom_import_simplexml($sx);
        var_dump($element->ownerDocument->documentURI, $element->getLineNo(), $sx->asXML());
        $element->setAttribute('shared', 'yes');
        $sx->child['added'] = 'both';
        var_dump((string) $sx['shared'], $element->firstElementChild->getAttribute('added'));
    }
}

function dumpSourceLines(DOMNode|Dom\Node $node): void {
    foreach ($node->childNodes as $child) {
        var_dump($child->nodeName, $child->getLineNo());
        dumpSourceLines($child);
    }
}

$xml = $documents[2];
$legacy = new DOMDocument();
$legacy->loadXML($xml);
dumpSourceLines($legacy);
dumpSourceLines(Dom\XMLDocument::createFromString($xml));

$namespaced = <<<'XML'
<root xmlns="urn:root" xmlns:p="urn:first" xml:lang="en">
  <p:child p:attr="one"/>
  <branch xmlns:p="urn:second" xmlns="">
    <p:child p:attr="two"/>
    <plain/>
  </branch>
</root>
XML;
$legacy->loadXML($namespaced);
var_dump($legacy->saveXML());
$xpath = new DOMXPath($legacy);
$xpath->registerNamespace('second', 'urn:second');
$branch = $legacy->documentElement->lastElementChild;
$rebound = $xpath->query('second:child', $branch)->item(0);
var_dump($branch->namespaceURI, $rebound->namespaceURI, $rebound->getLineNo());
var_dump($rebound->lookupNamespaceURI('p'), $rebound->getAttributeNS('urn:second', 'attr'));
foreach ([simplexml_load_string($namespaced), new SimpleXMLElement($namespaced)] as $sx) {
    var_dump($sx->getDocNamespaces(true), $sx->asXML());
    var_dump((string) $sx->children('p', true)->child->attributes('p', true)->attr);
    $element = dom_import_simplexml($sx);
    var_dump($element->getAttributeNS('http://www.w3.org/XML/1998/namespace', 'lang'));
}

$modern = Dom\XMLDocument::createFromString($namespaced);
$branch = $modern->documentElement->lastElementChild;
$xpath = new Dom\XPath($modern);
var_dump($xpath->query('p:child', $branch)->item(0)->namespaceURI);
var_dump($xpath->query('//p:child', $modern->documentElement)->length);
$declaration = $branch->getAttributeNodeNS('http://www.w3.org/2000/xmlns/', 'p');
var_dump($modern->C14N(), $modern->C14N(true));
var_dump($declaration === $branch->getAttributeNodeNS('http://www.w3.org/2000/xmlns/', 'p'));

$sx = simplexml_load_string($namespaced);
$modernRoot = Dom\import_simplexml($sx);
var_dump($modernRoot->attributes->length, $modernRoot->lookupNamespaceURI('p'));
var_dump($modernRoot->ownerDocument->saveXML($modernRoot), $sx->getDocNamespaces(true));
$modernRoot->appendChild($modernRoot->ownerDocument->createElementNS('urn:root', 'added'));
var_dump($modernRoot->ownerDocument->saveXML($modernRoot), $modernRoot->ownerDocument->xmlEncoding);
