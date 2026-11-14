<?php
// requires: dom simplexml

$file = tempnam(sys_get_temp_dir(), 'php-rs-dtd-');
try {
    file_put_contents($file, <<<'DTD'
<!ENTITY % model "(item+)">
<!ENTITY % choices "one | two">
<!ENTITY % default "'one'">
<!ENTITY % attributes "key ID #IMPLIED">
<!ELEMENT root %model;>
<!ELEMENT item EMPTY>
<!ATTLIST item mode (%choices;) %default; %attributes; literal CDATA "100%choices;">
DTD);
    $xml = '<!DOCTYPE root SYSTEM "' . $file . '"><root><item key="x"/></root>';
    foreach ([LIBXML_DTDLOAD, LIBXML_DTDATTR] as $flags) {
        $legacy = new DOMDocument;
        $legacy->loadXML($xml, $flags);
        $modern = Dom\XMLDocument::createFromString($xml, $flags);
        foreach ([$legacy, $modern] as $document) {
            $item = $document->getElementById('x');
            var_dump($item?->nodeName, $item?->getAttribute('mode'), $item?->getAttribute('literal'));
            echo str_replace($file, 'external.dtd', $document->saveXML()), "\n";
        }
        echo str_replace($file, 'external.dtd', simplexml_load_string($xml, options: $flags)->asXML());
    }
} finally {
    unlink($file);
}
