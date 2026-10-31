<?php
// requires: xsl
$sheet = new DOMDocument();
$sheet->loadXML(<<<'XML'
<?xml version="1.0"?>
<xsl:stylesheet version="1.0"
    xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
    xmlns:php="http://php.net/xsl">
  <xsl:param name="greeting" select="'hi '"/>
  <xsl:output method="xml" indent="no"/>
  <xsl:template match="/root">
    <out><xsl:value-of select="$greeting"/><xsl:value-of select="php:function('strtoupper', name)"/></out>
  </xsl:template>
</xsl:stylesheet>
XML);

$doc = new DOMDocument();
$doc->loadXML('<root><name>bob</name></root>');

$p = new XSLTProcessor();
var_dump($p->importStylesheet($sheet));
$p->registerPHPFunctions();
$p->setParameter('', 'greeting', 'hello ');
echo $p->transformToXml($doc);

// transformToDoc gives the same tree as a document
$p2 = new XSLTProcessor();
$p2->registerPHPFunctions();
$p2->importStylesheet($sheet);
$p2->setParameter('', 'greeting', 'x');
$out = $p2->transformToDoc($doc);
echo $out->saveXML();
