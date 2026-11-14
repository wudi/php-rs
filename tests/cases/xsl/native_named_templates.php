<?php
// requires: xsl

$stylesheet = new DOMDocument();
$stylesheet->loadXML(<<<'XML'
<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
  <xsl:param name="label" select="'default'"/>
  <xsl:template match="/">
    <out><xsl:call-template name="header"/><xsl:apply-templates select="root/item"/></out>
  </xsl:template>
  <xsl:template match="item">
    <xsl:call-template name="row"/>
  </xsl:template>
  <xsl:template name="header">
    <heading><xsl:value-of select="$label"/></heading>
  </xsl:template>
  <xsl:template name="row">
    <entry><xsl:call-template name="value"/><xsl:call-template name="value"/></entry>
  </xsl:template>
  <xsl:template name="value">
    <value><xsl:value-of select="."/></value>
  </xsl:template>
</xsl:stylesheet>
XML);

$input = new DOMDocument();
$input->loadXML('<root><item>A</item><item>B</item></root>');
$processor = new XSLTProcessor();
var_dump($processor->importStylesheet($stylesheet));
echo $processor->transformToXML($input);
$processor->setParameter('', 'label', 'changed');
var_dump($processor->transformToURI($input, 'php://output'));
$result = $processor->transformToDoc($input);
foreach ($result->getElementsByTagName('value') as $node) {
    var_dump($node->textContent, $node->getLineNo());
}
