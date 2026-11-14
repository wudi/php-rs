<?php
// requires: xsl zlib

$base = tempnam(sys_get_temp_dir(), 'xee');
file_put_contents($base . '.xml', '<data xmlns:p="urn:example"><p:item id="A"/><p:item id="B"/></data>');
file_put_contents($base . '.gz', gzencode('<data xmlns:p="urn:example"><p:item id="C"/></data>'));
$style = <<<XML
<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:example">
  <xsl:template match="/">
    <xsl:value-of select="document( '{basename}.xml' )/data/p:item/@id"/>
    <xsl:value-of select="document('compress.zlib://{$base}.gz')/data/p:item/@id"/>
    <xsl:value-of select="document('{basename}.xml')/data/p:item/@id"/>
  </xsl:template>
</xsl:stylesheet>
XML;
file_put_contents($base, str_replace('{basename}', basename($base), $style));
$sheet = new DOMDocument;
$sheet->load($base);
$input = new DOMDocument;
$input->loadXML('<root/>');
$processor = new XSLTProcessor;
var_dump($processor->importStylesheet($sheet));
echo $processor->transformToXML($input);
file_put_contents($base . '.xml', '<data xmlns:p="urn:example"><p:item id="D"/></data>');
echo $processor->transformToXML($input);
unlink($base . '.gz');
unlink($base . '.xml');
unlink($base);
