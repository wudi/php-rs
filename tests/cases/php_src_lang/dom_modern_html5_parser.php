<?php
$html = '<!doctype html><title>Page</title><p>before<table>foster<tr><td>cell</td></tr></table>'
    . '<svg xml:lang="en"><a xlink:href="a&amp;b"/></svg>';
foreach ([0, Dom\HTML_NO_DEFAULT_NS] as $flags) {
    $doc = Dom\HTMLDocument::createFromString($html, LIBXML_NOERROR | $flags);
    var_dump($doc->doctype->name, $doc->documentElement->namespaceURI);
    var_dump($doc->head?->firstChild?->textContent, $doc->body?->textContent);
    $svg = $doc->getElementsByTagName('svg')->item(0);
    var_dump($svg->namespaceURI);
    $attr = $svg->getAttributeNode('xml:lang');
    var_dump($attr->name, $attr->namespaceURI, $attr->value);
    $attr = $svg->firstChild->getAttributeNode('xlink:href');
    var_dump($attr->name, $attr->namespaceURI, $attr->value);
}
