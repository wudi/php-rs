<?php
// requires: xsl
$sheet = new DOMDocument();
$sheet->loadXML(<<<'XML'
<?xml version="1.0" encoding="UTF-8"?>
<xsl:stylesheet version="1.0"
    xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="html" encoding="utf-8" indent="yes"/>
  <xsl:template match="allusers">
    <html><body>
      <xsl:for-each select="user">
        <tr><td><xsl:value-of select="uid"/></td></tr>
      </xsl:for-each>
    </body></html>
  </xsl:template>
</xsl:stylesheet>
XML);

$doc = new DOMDocument();
$doc->loadXML('<allusers><user><uid>bob</uid></user><user><uid>joe</uid></user></allusers>');

$p = new XSLTProcessor();
$p->importStylesheet($sheet);
var_dump($p->transformToURI($doc, 'php://output'));
