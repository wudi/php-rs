<?php
// requires: xsl

// a callback may return a node from a document that nothing else owns: the
// transform keeps it alive until it ends
function external_node() {
    $d = new DOMDocument();
    $d->loadXML('<external>this is from another document</external>');
    return $d->documentElement;
}

$sheet = new DOMDocument();
$sheet->loadXML(<<<'XML'
<?xml version="1.0"?>
<xsl:stylesheet version="1.0"
    xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
    xmlns:php="http://php.net/xsl">
  <xsl:template match="/root">
    <out><xsl:copy-of select="php:function('external_node')"/></out>
  </xsl:template>
</xsl:stylesheet>
XML);

$doc = new DOMDocument();
$doc->loadXML('<root/>');

$p = new XSLTProcessor();
$p->registerPHPFunctions();
$p->importStylesheet($sheet);
echo $p->transformToXml($doc);

// registerPHPFunctions() with no argument accepts any function name, and a
// missing one is an Invalid callback error, not 'undefined function'
$sheet2 = new DOMDocument();
$sheet2->loadXML(<<<'XML'
<?xml version="1.0"?>
<xsl:stylesheet version="1.0"
    xmlns:xsl="http://www.w3.org/1999/XSL/Transform"
    xmlns:php="http://php.net/xsl">
  <xsl:template match="/root">
    <out><xsl:value-of select="php:function('no_such_function_here')"/></out>
  </xsl:template>
</xsl:stylesheet>
XML);

$p2 = new XSLTProcessor();
$p2->registerPHPFunctions();
$p2->importStylesheet($sheet2);
try {
    var_dump($p2->transformToXml($doc));
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
