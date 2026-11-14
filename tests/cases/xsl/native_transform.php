<?php
// requires: xsl

$stylesheet = new DOMDocument();
$stylesheet->loadXML(<<<'XML'
<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
  <xsl:template match="/">
    <out><first><xsl:value-of select="/doc/item"/></first><xsl:for-each select="/doc/item"><item><xsl:value-of select="."/></item></xsl:for-each></out>
  </xsl:template>
</xsl:stylesheet>
XML);
$input = new DOMDocument();
$input->loadXML('<doc><item>A</item><item>B</item></doc>');
$processor = new XSLTProcessor();
var_dump($processor->importStylesheet($stylesheet));
echo $processor->transformToXml($input);
var_dump($processor->transformToUri($input, 'php://output'));
$result = $processor->transformToDoc($input);
var_dump($result->saveXML(), $result->documentURI, $result->encoding);
var_dump($result->documentElement->getLineNo(), $result->documentElement->firstChild->firstChild->getLineNo());

$stylesheet->loadXML('<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0"><xsl:template match="/"><xsl:value-of select="/doc/item"/></xsl:template></xsl:stylesheet>');
var_dump($processor->importStylesheet($stylesheet));
echo $processor->transformToXml($input);
$textResult = $processor->transformToDoc($input, DOMDocument::class);
var_dump($textResult->saveXML(), $textResult->firstChild->getLineNo());
$stylesheet->documentElement->textContent = '';
$input->documentElement->firstChild->textContent = 'changed';
echo $processor->transformToXml($input);

$stylesheet->loadXML(<<<'XML'
<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
  <xsl:template match="/"><report><xsl:apply-templates select="doc/*"/></report></xsl:template>
  <xsl:template match="item"><entry><xsl:apply-templates/></entry></xsl:template>
  <xsl:template match="name"><label><xsl:value-of select="."/></label></xsl:template>
</xsl:stylesheet>
XML);
$input->loadXML('<doc><item>before<name>A</name><other>after</other></item><item><name>B</name></item></doc>');
var_dump($processor->importStylesheet($stylesheet));
echo $processor->transformToXml($input);
$result = $processor->transformToDoc($input);
var_dump($result->documentElement->firstChild->firstElementChild->getLineNo());

$stylesheet->loadXML(<<<'XML'
<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
  <xsl:param name="label" select="'default'"/>
  <xsl:param name="suffix"/>
  <xsl:template match="/"><out><xsl:value-of select="$label"/><xsl:value-of select="$suffix"/></out></xsl:template>
</xsl:stylesheet>
XML);
var_dump($processor->importStylesheet($stylesheet));
echo $processor->transformToXml($input);
$processor->setParameter('', ['label' => "a'\"&<>\r\n", 'suffix' => 'é']);
echo $processor->transformToXml($input);
var_dump($processor->transformToDoc($input)->documentElement->textContent);
var_dump($processor->transformToUri($input, 'php://output'));
$processor->removeParameter('', 'label');
echo $processor->transformToXml($input);
$processor->removeParameter('', 'suffix');
echo $processor->transformToXml($input);

$stylesheet->loadXML(<<<'XML'
<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" xmlns:p="urn:outer" xmlns:q="urn:outer" version="1.0">
  <xsl:param name="value" select="'plain'"/>
  <xsl:param name="p:value" select="'outer'"/>
  <xsl:param xmlns:p="urn:inner" name="p:value" select="'inner'"/>
  <xsl:template match="/doc">
    <xsl:text>literal {&lt;}: </xsl:text>
    <xsl:value-of select="$value"/><xsl:text>|</xsl:text>
    <xsl:value-of select="$q:value"/><xsl:text>|</xsl:text>
    <xsl:value-of xmlns:q="urn:inner" select="$q:value"/>
  </xsl:template>
</xsl:stylesheet>
XML);
var_dump($processor->importStylesheet($stylesheet));
echo $processor->transformToXml($input);
$processor->setParameter('', 'value', 'unqualified');
$processor->setParameter('urn:outer', 'value', 'first');
$processor->setParameter('', '{urn:inner}value', 'second');
echo $processor->transformToXml($input);
var_dump($processor->transformToDoc($input)->firstChild->textContent);
var_dump($processor->transformToUri($input, 'php://output'));
$processor->removeParameter('urn:outer', 'value');
echo $processor->transformToXml($input);

$processor->removeParameter('', 'value');
$processor->removeParameter('', '{urn:inner}value');
$stylesheet->loadXML(<<<'XML'
<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
  <xsl:template match="/">
    <result z="é文" a="&quot;&apos;&amp;&lt;&gt;&#9;&#10;&#13;" empty="">
      <item third="3" second="2" first="1"/>
    </result>
  </xsl:template>
</xsl:stylesheet>
XML);
var_dump($processor->importStylesheet($stylesheet), $processor->transformToXml($input));
var_dump($processor->transformToUri($input, 'php://output'));
$result = $processor->transformToDoc($input);
var_dump($result->saveXML(), $result->documentElement->getAttribute('a'));

$stylesheet->loadXML(<<<'XML'
<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">
  <xsl:template match="/">
    <result first="{/items/item}" missing="{/items/missing}" braces="{{start}}-{ /items/item/@id }-{{end}}">
      <xsl:for-each select="/items/item"><item id="{@id}" label="item: {.}"/></xsl:for-each>
    </result>
  </xsl:template>
</xsl:stylesheet>
XML);
$input->loadXML('<items><item id="one&amp;two">Aé</item><item id="three">B</item></items>');
var_dump($processor->importStylesheet($stylesheet), $processor->transformToXml($input));
var_dump($processor->transformToUri($input, 'php://output'));
$result = $processor->transformToDoc($input);
var_dump($result->saveXML(), $result->documentElement->getAttribute('braces'));

foreach ([
    'method="xml" encoding="utf-8"',
    'method="xml" encoding="ISO-8859-1" standalone="yes"',
    'method="xml" encoding="US-ASCII" omit-xml-declaration="yes"',
    'method="xml" version="1.1" standalone="no" indent="no"',
] as $output) {
    $stylesheet->loadXML('<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform"><xsl:output '.$output.'/><xsl:template match="/"><html a="é€">é€</html></xsl:template></xsl:stylesheet>');
    var_dump($processor->importStylesheet($stylesheet));
    var_dump(bin2hex($processor->transformToXml($input)));
    ob_start();
    $written = $processor->transformToUri($input, 'php://output');
    $contents = ob_get_clean();
    var_dump($written, bin2hex($contents));
    $result = $processor->transformToDoc($input);
    var_dump($result->xmlEncoding, $result->xmlVersion, $result->xmlStandalone, bin2hex($result->saveXML()));
}

$stylesheet->loadXML(<<<'XML'
<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:output method="xml" encoding="ISO-8859-1" indent="no"/>
  <xsl:template match="/">
    <list><xsl:apply-templates select="/chapter/body/row"/></list>
  </xsl:template>
  <xsl:template match="row">
    <line><xsl:for-each select="entry"><xsl:value-of select="."/><xsl:text> </xsl:text></xsl:for-each></line>
  </xsl:template>
</xsl:stylesheet>
XML);
$input->loadXML('<?xml version="1.0" encoding="ISO-8859-1"?><chapter><body><row><entry>A</entry><entry>B</entry></row><row><entry>'.chr(0xe9).'</entry></row></body></chapter>');
var_dump($processor->importStylesheet($stylesheet));
var_dump(bin2hex($processor->transformToXml($input)));
ob_start();
$written = $processor->transformToUri($input, 'php://output');
$contents = ob_get_clean();
var_dump($written, bin2hex($contents), bin2hex($processor->transformToDoc($input)->saveXML()));

$stylesheet->loadXML(<<<'XML'
<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:param name="label" select="'default'"/>
  <xsl:template match="/">
    <list>
      <item><xsl:value-of select="$label"/></item>
      <item key="second"/>
    </list>
  </xsl:template>
</xsl:stylesheet>
XML);
$processor = new XSLTProcessor();
$processor->importStylesheet($stylesheet);
$processor->setParameter('', 'label', 'override & "quote"');
var_dump($processor->transformToXml($input));
$result = $processor->transformToDoc($input);
var_dump($result->saveXML());
foreach ($result->getElementsByTagName('item') as $item) {
    var_dump($item->getLineNo(), $item->attributes->length);
}

$stylesheet->loadXML(<<<'XML'
<xsl:stylesheet version="1.0" xmlns:xsl="http://www.w3.org/1999/XSL/Transform">
  <xsl:template match="/">
    <result><xsl:apply-templates select="items/item"/></result>
  </xsl:template>
  <xsl:template match="item">
    <case>
      <xsl:if test="@flag"><flag-present/></xsl:if>
      <xsl:if test="not(@flag)"><flag-missing/></xsl:if>
      <xsl:if test="@flag != 'yes'"><flag-different/></xsl:if>
      <xsl:choose>
        <xsl:when test="value = 'first=one'"><match>first</match></xsl:when>
        <xsl:when test="value = 'second'"><match>second</match></xsl:when>
        <xsl:otherwise><match>other</match></xsl:otherwise>
      </xsl:choose>
      <xsl:choose><xsl:when test="false()"><missing/></xsl:when></xsl:choose>
    </case>
  </xsl:template>
</xsl:stylesheet>
XML);
$input->loadXML('<items><item flag=""><value>second</value><value>first=one</value></item><item><value>second</value></item><item flag="yes"/></items>');
$processor = new XSLTProcessor();
var_dump($processor->importStylesheet($stylesheet), $processor->transformToXml($input));
var_dump($processor->transformToUri($input, 'php://output'));
$result = $processor->transformToDoc($input);
var_dump($result->saveXML());
foreach ($result->getElementsByTagName('match') as $match) {
    var_dump($match->textContent, $match->getLineNo());
}
