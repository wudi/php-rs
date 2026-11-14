<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY inner '<p:inner/>'>
<!ENTITY outer '<p:item p:attr="value">
	<child>&inner;</child>
<p:ñ/></p:item>'>
]>
<root xmlns="urn:root" xmlns:p="urn:outside">&outer;&outer;</root>
XML;

$parse = [
    static function (int $flags) use ($xml) {
        $document = new DOMDocument;
        $document->loadXML($xml, $flags);
        return $document;
    },
    static fn (int $flags) => Dom\XMLDocument::createFromString($xml, $flags),
];

foreach ([0, LIBXML_NOWARNING] as $flags) {
    foreach ($parse as $load) {
        libxml_clear_errors();
        $document = $load($flags);
        $item = $document->documentElement->firstChild->firstChild->firstChild;
        var_dump($item->nodeName, $item->namespaceURI, $item->getAttribute('attr'));
        echo $document->saveXML($item), "\n";
        var_dump(get_object_vars(libxml_get_last_error()));
    }
    var_dump(simplexml_load_string($xml, null, $flags)->getName());
}

libxml_use_internal_errors(true);
foreach ($parse as $load) {
    libxml_clear_errors();
    $load(LIBXML_NOWARNING);
    foreach (libxml_get_errors() as $error) {
        var_dump(get_object_vars($error));
    }
}
libxml_use_internal_errors(false);
