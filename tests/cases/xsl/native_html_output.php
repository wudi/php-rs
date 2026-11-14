<?php
// requires: xsl

$input = new DOMDocument();
$input->loadXML('<root><name>Élodie</name></root>');

foreach ([
    '',
    '<xsl:output method="html"/>',
    '<xsl:output method="html" encoding="utf-8" indent="no"/>',
    '<xsl:output method="html" encoding="ISO-8859-1" indent="yes"/>',
] as $output) {
    $stylesheet = new DOMDocument();
    $stylesheet->loadXML(
        '<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">'
        . $output . <<<'XML'
        <xsl:template match="/">
          <HTML><head><title>Test</title></head><body><div>
            <input checked="checked"/><br/>
            <p><xsl:value-of select="/root/name"/></p>
            <script>x &lt; y &amp; z</script>
            <a href="https://example.test/café menu" title="A &quot;title&quot;">Link</a><custom/>
          </div></body></HTML>
        </xsl:template></xsl:stylesheet>
        XML
    );
    $processor = new XSLTProcessor();
    var_dump($processor->importStylesheet($stylesheet));
    $html = $processor->transformToXML($input);
    var_dump(bin2hex($html));
    $uri = 'php://output';
    ob_start();
    $size = $processor->transformToURI($input, $uri);
    var_dump($size, ob_get_clean() === $html);
    $doc = $processor->transformToDoc($input);
    var_dump($doc->nodeType, $doc->xmlVersion, $doc->xmlStandalone, $doc->encoding);
    var_dump($doc->getElementsByTagName('meta')->length, bin2hex($doc->saveXML()));
}
