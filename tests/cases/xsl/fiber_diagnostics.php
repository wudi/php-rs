<?php
// requires: xsl

// Each transformation can report a warning and suspend its PHP error handler.
set_error_handler(function (int $level, string $message): bool {
    echo "handler:$level:$message\n";
    echo Fiber::suspend("park:warning"), "\n";
    return true;
});
function pause_transform(string $name): string {
    return Fiber::suspend("park:$name");
}
function xsl_job(string $name): string|false {
    $sheet = new DOMDocument();
    $sheet->loadXML(<<<'XML'
<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:php="http://php.net/xsl">
    <xsl:template match="/root"><out><xsl:value-of select="php:function('pause_transform', string(@name))"/></out><xsl:message>transform complete</xsl:message></xsl:template>
</xsl:stylesheet>
XML);
    $doc = new DOMDocument();
    $doc->loadXML("<root name='$name'/>");
    $proc = new XSLTProcessor();
    $proc->registerPHPFunctions('pause_transform');
    $proc->importStylesheet($sheet);
    return $proc->transformToXml($doc);
}
$a = new Fiber(fn () => xsl_job('a'));
$b = new Fiber(fn () => xsl_job('b'));
echo $a->start(), "\n";
echo $b->start(), "\n";
echo $a->resume('answer-a'), "\n";
$a->resume('continue-a');
echo $a->getReturn();
echo $b->resume('answer-b'), "\n";
$b->resume('continue-b');
echo $b->getReturn();
