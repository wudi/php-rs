<?php
// requires: dom simplexml

$file = tempnam(sys_get_temp_dir(), 'php-rs-dtd-');
try {
    file_put_contents($file, <<<'DTD'
<![IGNORE[
<!ATTLIST root hidden CDATA "ignored">
<![INCLUDE[<!ATTLIST root nested CDATA "ignored">]]>
]]>
<![ INCLUDE [
<!-- literal <![ and ]]> -->
<?dtd processing instruction?>
<!ATTLIST root first CDATA "included">
<![IGNORE[arbitrary < text & % and <![nested]]> text]]>
<![INCLUDE[
<!ATTLIST root second CDATA "nested">
<!ENTITY greeting "hello ]]>">
]]>
]]>
DTD);
    $xml = '<!DOCTYPE root SYSTEM "' . $file . '"><root/>';
    foreach ([LIBXML_DTDLOAD, LIBXML_DTDATTR] as $flags) {
        $legacy = new DOMDocument;
        $legacy->loadXML($xml, $flags);
        $modern = Dom\XMLDocument::createFromString($xml, $flags);
        foreach ([$legacy, $modern] as $document) {
            foreach (['hidden', 'nested', 'first', 'second'] as $name) {
                var_dump($document->documentElement->getAttribute($name));
            }
            echo str_replace($file, 'external.dtd', $document->saveXML()), "\n";
        }
        echo str_replace($file, 'external.dtd', simplexml_load_string($xml, options: $flags)->asXML());
    }
} finally {
    unlink($file);
}
