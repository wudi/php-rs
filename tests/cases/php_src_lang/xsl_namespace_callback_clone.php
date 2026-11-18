<?php
// requires: xsl
function inspect_namespace(array $nodes): string {
    $node = clone $nodes[0];
    return $node->nodeName . ' ' . $node->nodeValue . ' ' . $node->parentNode->nodeName;
}
$input = new DOMDocument();
$input->loadXML('<input xmlns:local="urn:test"/>');
$style = new DOMDocument();
$style->loadXML(<<<'XML'
<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:php="http://php.net/xsl">
  <xsl:output method="text"/>
  <xsl:template match="/">
    <xsl:value-of select="php:function('inspect_namespace', /input/namespace::local)"/>
  </xsl:template>
</xsl:stylesheet>
XML);
$proc = new XSLTProcessor();
$proc->registerPHPFunctions('inspect_namespace');
$proc->importStylesheet($style);
var_dump($proc->transformToXML($input));
