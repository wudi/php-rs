<?php
$doc = Dom\HTMLDocument::createFromString('<div><i>old</i></div><table></table><style></style>', LIBXML_NOERROR);
$div = $doc->getElementsByTagName('div')->item(0);
$old = $div->firstChild;
$div->innerHTML = '<p>one<br>two &nbsp;</p>';
var_dump($div->innerHTML, $old->outerHTML, $old->parentNode);
$paragraph = $div->firstChild;
$paragraph->outerHTML = '<b>one</b><i>two</i>';
var_dump($div->innerHTML, $paragraph->outerHTML, $paragraph->parentNode);
$doc->getElementsByTagName('table')->item(0)->innerHTML = '<tr><td>cell';
$doc->getElementsByTagName('style')->item(0)->innerHTML = '<p>literal</p>';
var_dump($doc->body->innerHTML, $doc->head->innerHTML);
$div->firstChild->outerHTML = '';
var_dump($div->innerHTML);
try {
    $doc->documentElement->outerHTML = '<html></html>';
} catch (DOMException $e) {
    var_dump($e->getCode(), $e->getMessage());
}

$xml = Dom\XMLDocument::createEmpty();
$root = $xml->appendChild($xml->createElement('root'));
$root->setAttributeNS('http://www.w3.org/2000/xmlns/', 'xmlns:p', 'urn:p');
$root->insertAdjacentHTML(Dom\AdjacentPosition::AfterBegin, '<p:child/>');
echo $xml->saveXML(), "\n";

$fragment = $xml->createDocumentFragment();
$anchor = $fragment->appendChild($xml->createElement('anchor'));
$anchor->insertAdjacentHTML(Dom\AdjacentPosition::BeforeBegin, '<sibling/>');
echo $xml->saveXML($fragment), "\n";
