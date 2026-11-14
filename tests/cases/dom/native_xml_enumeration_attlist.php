<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!NOTATION gif SYSTEM "image/gif">
<!ATTLIST root color ( red|green
                     |blue ) #REQUIRED p:format NOTATION ( gif ) #IMPLIED
                     version (1 | 2) #IMPLIED>
]>
<root xmlns:p="urn:test" color="  green  " p:format=" gif " version=" 2 "/>
XML;

$legacy = new DOMDocument;
$legacy->loadXML($xml);
$modern = Dom\XMLDocument::createFromString($xml);
foreach ([$legacy, $modern] as $document) {
    $root = $document->documentElement;
    var_dump($document->doctype->internalSubset,
        $root->getAttribute('color'), $root->getAttributeNS('urn:test', 'format'),
        $root->getAttribute('version'), $root->getLineNo());
    echo $document->saveXML(), "\n";
}
echo simplexml_load_string($xml)->asXML();

libxml_use_internal_errors(true);
foreach (['a (red|red) #IMPLIED', 'a NOTATION (1) #IMPLIED',
          'a (red) #IMPLIEDb CDATA #IMPLIED'] as $declaration) {
    var_dump($legacy->loadXML("<!DOCTYPE root [<!ATTLIST root $declaration>]><root/>"));
    foreach (libxml_get_errors() as $error) {
        var_dump($error->code);
    }
    libxml_clear_errors();
}
