<?php
// requires: dom simplexml

$directory = __DIR__;
$temp = tempnam(sys_get_temp_dir(), 'php-rs-dtd-');
unlink($temp);
mkdir($temp);
$base = $temp . '/input.xml';
try {
    $xml = '<!DOCTYPE root SYSTEM "' . $directory . '/native_xml_external.dtd">'
        . '<root><item key="x">text</item></root>';
    $withInternal = '<!DOCTYPE root SYSTEM "native_xml_external.dtd" ['
        . '<!ATTLIST item source CDATA "internal">]>'
        . '<root><item key="x">&greeting;</item></root>';
    foreach ([0, LIBXML_DTDLOAD, LIBXML_DTDATTR] as $flags) {
        $legacy = new DOMDocument;
        $before = fopen('php://memory', 'r');
        $legacy->loadXML($xml, $flags);
        $after = fopen('php://memory', 'r');
        var_dump(get_resource_id($after) - get_resource_id($before));
        fclose($before);
        fclose($after);
        $modern = Dom\XMLDocument::createFromString($xml, $flags);
        foreach ([$legacy, $modern] as $doc) {
            $item = $doc->documentElement->firstChild;
            var_dump($item->getAttribute('source'), $item->hasAttribute('source'),
                $doc->getElementById('x')?->nodeName);
            echo str_replace($directory, '__DIR__', $doc->saveXML()), "\n";
        }
    }
    // A local document resolves a relative system identifier beside itself.
    copy($directory . '/native_xml_external.dtd', $temp . '/native_xml_external.dtd');
    file_put_contents($base, $withInternal);
    $legacy = new DOMDocument;
    $legacy->load($base, LIBXML_DTDATTR);
    $modern = Dom\XMLDocument::createFromFile($base, LIBXML_DTDATTR);
    foreach ([$legacy, $modern] as $doc) {
        var_dump($doc->doctype->internalSubset, $doc->getElementById('x')->textContent);
        echo str_replace($directory, '__DIR__', $doc->saveXML()), "\n";
    }
    echo str_replace($directory, '__DIR__', simplexml_load_file($base, options: LIBXML_DTDATTR)->asXML());
} finally {
    unlink($base);
    unlink($temp . '/native_xml_external.dtd');
    rmdir($temp);
}
