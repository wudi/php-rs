<?php
// requires: dom simplexml

$dir = tempnam(sys_get_temp_dir(), 'php-rs-dtd-');
unlink($dir);
mkdir($dir);
mkdir($dir . '/nested');

try {
    file_put_contents($dir . '/root.dtd', <<<'DTD'
<!ENTITY % first SYSTEM "nested/first.dtd">
<!ENTITY % unused SYSTEM "missing.dtd">
%first;
%second;
DTD);
    file_put_contents($dir . '/nested/first.dtd', <<<'DTD'
<?xml encoding="UTF-8"?>
<!ENTITY % second PUBLIC "-//Example//DTD Second//EN" "second.dtd">
<!ATTLIST root first CDATA "one">
DTD);
    file_put_contents($dir . '/nested/second.dtd',
        "<?xml encoding='ISO-8859-1'?><!ATTLIST root second CDATA 'caf\xe9'>");
    $xml = '<!DOCTYPE root SYSTEM "' . $dir . '/root.dtd"><root/>';
    foreach ([LIBXML_DTDLOAD, LIBXML_DTDATTR] as $flags) {
        $legacy = new DOMDocument;
        $before = fopen('php://memory', 'r');
        $legacy->loadXML($xml, $flags);
        $after = fopen('php://memory', 'r');
        var_dump(get_resource_id($after) - get_resource_id($before));
        fclose($before);
        fclose($after);
        $modern = Dom\XMLDocument::createFromString($xml, $flags);
        foreach ([$legacy, $modern] as $document) {
            $root = $document->documentElement;
            var_dump($root->getAttribute('first'), $root->getAttribute('second'));
            echo str_replace($dir, 'external', $document->saveXML()), "\n";
        }
        echo str_replace($dir, 'external', simplexml_load_string($xml, options: $flags)->asXML());
    }
} finally {
    unlink($dir . '/root.dtd');
    unlink($dir . '/nested/first.dtd');
    unlink($dir . '/nested/second.dtd');
    rmdir($dir . '/nested');
    rmdir($dir);
}
