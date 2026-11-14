<?php
// requires: xsl

$root = '<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">';
$close = '</xsl:stylesheet>';
$dir = tempnam(sys_get_temp_dir(), 'xsl-import');
unlink($dir);
mkdir($dir);

try {
    file_put_contents("$dir/base.xsl", $root."
".'<xsl:output method="xml" encoding="US-ASCII" standalone="yes" omit-xml-declaration="yes" indent="no"/>
<xsl:param name="label" select="\'base\'"/>
<xsl:template match="/item"><base/></xsl:template>
<xsl:template match="leaf"><leaf>base</leaf></xsl:template>
<xsl:template match="branch"><branch>base</branch></xsl:template>'.$close);
    file_put_contents("$dir/middle.xsl", $root.'
<xsl:import href="base.xsl"/>
<xsl:param name="label" select="\'middle\'"/>
<xsl:template match="leaf"><leaf>middle</leaf></xsl:template>'.$close);
    file_put_contents("$dir/later.xsl", $root.'
<xsl:output encoding="ISO-8859-1"/>
<xsl:template match="leaf"><leaf>été</leaf></xsl:template>
<xsl:template match="/item"><later/></xsl:template>'.$close);

    file_put_contents("$dir/wrapper.xsl", $root.'
<xsl:import href="middle.xsl"/>
<xsl:template match="/item"><included label="active"><xsl:value-of select="$label"/><xsl:apply-templates/></included></xsl:template>'.$close);
    file_put_contents("$dir/outer.xsl", $root.'<xsl:include href="wrapper.xsl"/>'.$close);

    $sheet = new DOMDocument();
    $sheet->loadXML($root.'
<xsl:import href="middle.xsl"/>
<xsl:import href="later.xsl"/>
<xsl:output version="1.1" standalone="yes"/>
<xsl:output standalone="no" omit-xml-declaration="no"/>
<xsl:template match="/"><out><xsl:apply-templates select="item"/></out></xsl:template>
<xsl:template match="item"><item label="active"><xsl:value-of select="$label"/><xsl:apply-templates/></item></xsl:template>'.$close);
    $sheet->documentURI = "$dir/main.xsl";
    $input = new DOMDocument();
    $input->loadXML('<item><leaf/><branch/></item>');
    $processor = new XSLTProcessor();
    var_dump($processor->importStylesheet($sheet), $processor->transformToXml($input));
    var_dump($processor->transformToUri($input, 'php://output'));
    $processor->setParameter('', 'label', 'override');
    $result = $processor->transformToDoc($input);
    var_dump($result->saveXML(), $result->xmlVersion, $result->xmlEncoding, $result->xmlStandalone);
    foreach ($result->getElementsByTagName('*') as $element) {
        var_dump($element->tagName, $element->getLineNo());
    }
    $sheet->loadXML($root.'
<xsl:import href="later.xsl"/>
<xsl:template match="/"><out><xsl:apply-templates select="item"/></out></xsl:template>
<xsl:include href="outer.xsl"/>
<xsl:template match="branch"><branch>main</branch></xsl:template>'.$close);
    $sheet->documentURI = "$dir/main.xsl";
    $processor = new XSLTProcessor();
    var_dump($processor->importStylesheet($sheet), $processor->transformToXml($input));
    $result = $processor->transformToDoc($input);
    var_dump($result->saveXML());
    foreach ($result->getElementsByTagName('*') as $element) {
        var_dump($element->tagName, $element->getLineNo());
    }
    file_put_contents("$dir/rules.xsl", $root.'
<xsl:template match="leaf"><rule><xsl:apply-imports/></rule></xsl:template>'.$close);
    $sheet->loadXML($root.'
<xsl:import href="middle.xsl"/>
<xsl:import href="rules.xsl"/>
<xsl:template match="/"><out><xsl:apply-templates select="item"/></out></xsl:template>
<xsl:template match="item"><item><xsl:apply-imports/></item></xsl:template>
<xsl:template match="container"><container><xsl:apply-imports/></container></xsl:template>
<xsl:template match="leaf"><leaf><xsl:apply-imports/></leaf></xsl:template>
<xsl:template match="branch"><branch>main</branch></xsl:template>'.$close);
    $sheet->documentURI = "$dir/main.xsl";
    $processor = new XSLTProcessor();
    var_dump($processor->importStylesheet($sheet), $processor->transformToXml($input));
    $input->loadXML('<container>text<leaf/><branch/></container>');
    $sheet->loadXML(str_replace('select="item"', 'select="container"', $sheet->saveXML()));
    $sheet->documentURI = "$dir/main.xsl";
    var_dump($processor->importStylesheet($sheet), $processor->transformToXml($input));
    var_dump($processor->transformToUri($input, 'php://output'));
    $result = $processor->transformToDoc($input);
    var_dump($result->saveXML());
    foreach ($result->getElementsByTagName('leaf') as $element) {
        var_dump($element->getLineNo());
    }
    $sheet->loadXML($root.'
<xsl:template match="/"><out><xsl:apply-imports/></out></xsl:template>
<xsl:template match="container"><container><xsl:apply-templates/></container></xsl:template>
<xsl:template match="leaf"><leaf>local</leaf></xsl:template>'.$close);
    var_dump($processor->importStylesheet($sheet), $processor->transformToXml($input));
} finally {
    unlink("$dir/rules.xsl");
    unlink("$dir/outer.xsl");
    unlink("$dir/wrapper.xsl");
    unlink("$dir/later.xsl");
    unlink("$dir/middle.xsl");
    unlink("$dir/base.xsl");
    rmdir($dir);
}
