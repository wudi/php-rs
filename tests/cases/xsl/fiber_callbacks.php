<?php
// requires: xsl

// Each suspended evaluation keeps its own callback registration table.
function pause_transform(string $name): string {
    return Fiber::suspend("park:$name");
}
function finish_a(): string { return 'only-a'; }
function finish_b(): string { return 'only-b'; }
function xsl_job(string $name): string|false {
    $sheet = new DOMDocument();
    $sheet->loadXML(<<<'XML'
<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:php="http://php.net/xsl">
    <xsl:template match="/root"><out><xsl:value-of select="php:function('pause_transform', string(@name))"/><xsl:value-of select="php:function(concat('finish_', @name))"/></out></xsl:template>
</xsl:stylesheet>
XML);
    $doc = new DOMDocument();
    $doc->loadXML("<root name='$name'/>");
    $proc = new XSLTProcessor();
    $proc->registerPHPFunctions(['pause_transform', 'finish_' . $name]);
    $proc->importStylesheet($sheet);
    return $proc->transformToXml($doc);
}
$a = new Fiber(fn () => xsl_job('a'));
$b = new Fiber(fn () => xsl_job('b'));
echo $a->start(), "\n";
echo $b->start(), "\n";
$a->resume('answer-a');
echo $a->getReturn();
$b->resume('answer-b');
echo $b->getReturn();
