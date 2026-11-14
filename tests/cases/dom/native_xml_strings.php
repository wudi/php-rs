<?php
// requires: dom simplexml

$documents = [
    '<!--before--><root id="A&amp;B"><child>é&amp;<![CDATA[<>]]></child><?data value?></root><!--after-->',
    '<?xml version="1.0" encoding="utf-8" standalone="no"?><root><child value="&#10;"/></root>',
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
