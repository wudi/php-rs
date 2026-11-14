<?php
// requires: dom

$xml = '<?xml version="1.0" encoding="UTF-8"?><root>' . "\xc3\xa9\x80" . '</root>';
$document = Dom\XMLDocument::createFromString($xml, overrideEncoding: 'Windows-1252');
var_dump($document->charset, bin2hex($document->documentElement->textContent));

$xml = '<?xml version="1.0" encoding="ISO-8859-1"?><root>é</root>';
$document = Dom\XMLDocument::createFromString($xml, overrideEncoding: 'utf-8');
var_dump($document->charset, bin2hex($document->documentElement->textContent));
