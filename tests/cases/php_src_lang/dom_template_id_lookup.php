<?php

$document = Dom\HTMLDocument::createFromString(
    '<!doctype html><div id="host"><p id="first">FIRST</p>'
    . '<template id="tpl"><div id="inner">HELLO</div>'
    . '<template><span id="nested">NESTED</span></template><b id="shared">HIDDEN</b>'
    . '<b id="first">HIDDEN</b>'
    . '</template><p id="shared">VISIBLE</p></div>',
    LIBXML_NOERROR
);
$xpath = new Dom\XPath($document);
foreach (['inner', 'nested', 'first', 'shared'] as $id) {
    var_dump($document->getElementById($id)?->textContent);
    var_dump($xpath->query("id('$id')")->item(0)?->textContent);
}

$template = $document->getElementById('tpl');
var_dump($template->innerHTML);
$template->innerHTML = '<p id="set">WORLD</p>';
var_dump($document->getElementById('set'));
var_dump($xpath->query("id('set')")->length);
var_dump($template->innerHTML);
var_dump($xpath->query("id('shared')")->item(0)?->textContent);
$document->getElementById('host')->innerHTML = '';

$document->body->innerHTML = '<p id="added">ADDED</p>';
var_dump($xpath->query("id('added')")->item(0)?->textContent);
