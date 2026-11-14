<?php
// requires: dom simplexml

$file = tempnam(sys_get_temp_dir(), 'php-rs-dtd-');
try {
    file_put_contents($file, <<<'DTD'
<!ENTITY % attributes '<!ATTLIST root flag CDATA "expanded">'>
<!ENTITY % enabled "INCLUDE">
<!ENTITY % disabled "IGNORE">
<![%enabled;[
%attributes;
<!ENTITY greeting "hello">
]]>
<![%disabled;[
<!ATTLIST root hidden CDATA "ignored">
]]>
<!ENTITY % greeting "separate parameter entity">
DTD);
    $xml = '<!DOCTYPE root SYSTEM "' . $file . '"><root>&greeting;</root>';
    foreach ([LIBXML_DTDLOAD, LIBXML_DTDATTR] as $flags) {
        $legacy = new DOMDocument;
        $legacy->loadXML($xml, $flags);
        $modern = Dom\XMLDocument::createFromString($xml, $flags);
        foreach ([$legacy, $modern] as $document) {
            $root = $document->documentElement;
            var_dump($root->getAttribute('flag'), $root->hasAttribute('hidden'), $root->textContent);
            echo str_replace($file, 'external.dtd', $document->saveXML()), "\n";
        }
        echo str_replace($file, 'external.dtd', simplexml_load_string($xml, options: $flags)->asXML());
    }
} finally {
    unlink($file);
}
