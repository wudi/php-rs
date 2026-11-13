<?php
$doc = Dom\HTMLDocument::createFromString(
    '<!DOCTYPE html><p title="&quot; &lt; &gt; &amp; &nbsp;">é &amp; &lt; &gt; &nbsp;</p>' .
    '<script>if (a < b && c > d) {}</script><br>',
    LIBXML_NOERROR,
);
$p = $doc->getElementsByTagName('p')->item(0);
var_dump($doc->saveHTML(), $doc->saveHTML($p));
$foreign = $p->appendChild($doc->createElementNS('urn:example', 'x:br'));
$foreign->textContent = 'λ';
$doc->charset = 'windows-1252';
var_dump(bin2hex($doc->saveHTML($p)));

var_dump($p->innerHTML, $p->outerHTML);
$br = $doc->getElementsByTagName('br')->item(0);
$br->appendChild($doc->createTextNode('hidden'));
var_dump($br->innerHTML, $br->outerHTML);
