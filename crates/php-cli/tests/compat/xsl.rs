#[cfg(all(feature = "ext-dom", feature = "ext-xsl", feature = "ext-zlib"))]
#[test]
fn native_document() {
    super::Case::new("xsl/native_document.php", r#"<?php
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
"#)
        .check(b"bool(true)\n<?xml version=\"1.0\"?>\nACA\n<?xml version=\"1.0\"?>\nDCD\n", 0);
}

#[cfg(all(feature = "ext-dom", feature = "ext-xsl"))]
#[test]
fn native_import() {
    super::Case::new("xsl/native_import.php", r#"<?php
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
"#)
        .check(b"bool(true)\nstring(142) \"<?xml version=\"1.1\" encoding=\"ISO-8859-1\" standalone=\"no\"?>\n<out><item label=\"active\">middle<leaf>\xe9t\xe9</leaf><branch>base</branch></item></out>\"\n<?xml version=\"1.1\" encoding=\"ISO-8859-1\" standalone=\"no\"?>\n<out><item label=\"active\">middle<leaf>\xe9t\xe9</leaf><branch>base</branch></item></out>int(142)\nstring(129) \"<?xml version=\"1.1\" encoding=\"ISO-8859-1\"?>\n<out><item label=\"active\">override<leaf>\xe9t\xe9</leaf><branch>base</branch></item></out>\n\"\nstring(3) \"1.1\"\nstring(10) \"ISO-8859-1\"\nbool(false)\nstring(3) \"out\"\nint(6)\nstring(4) \"item\"\nint(7)\nstring(4) \"leaf\"\nint(3)\nstring(6) \"branch\"\nint(6)\nbool(true)\nstring(93) \"<out><included label=\"active\">middle<leaf>middle</leaf><branch>main</branch></included></out>\"\nstring(136) \"<?xml version=\"1.0\" encoding=\"US-ASCII\"?>\n<out><included label=\"active\">middle<leaf>middle</leaf><branch>main</branch></included></out>\n\"\nstring(3) \"out\"\nint(3)\nstring(8) \"included\"\nint(3)\nstring(4) \"leaf\"\nint(4)\nstring(6) \"branch\"\nint(5)\nbool(true)\nstring(31) \"<out><item><base/></item></out>\"\nbool(true)\nstring(104) \"<out><container>text<leaf><rule><leaf>middle</leaf></rule></leaf><branch>main</branch></container></out>\"\n<out><container>text<leaf><rule><leaf>middle</leaf></rule></leaf><branch>main</branch></container></out>int(104)\nstring(147) \"<?xml version=\"1.0\" encoding=\"US-ASCII\"?>\n<out><container>text<leaf><rule><leaf>middle</leaf></rule></leaf><branch>main</branch></container></out>\n\"\nint(8)\nint(4)\nbool(true)\nstring(79) \"<?xml version=\"1.0\"?>\n<out><container>text<leaf>local</leaf></container></out>\n\"\n", 0);
}

#[cfg(all(feature = "ext-dom", feature = "ext-xsl", feature = "ext-zlib"))]
#[test]
fn native_include() {
    super::Case::new("xsl/native_include.php", r#"<?php
// requires: xsl zlib

$root = '<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">';
$close = '</xsl:stylesheet>';
$output = '<xsl:output method="xml" encoding="ISO-8859-1" indent="no"/>';
$dir = tempnam(sys_get_temp_dir(), 'xsl-include');
unlink($dir);
mkdir($dir);
mkdir("$dir/nested");
$cwd = getcwd();

try {
    $template = "<xsl:template match=\"/\">\r\n<out\r label=\"source\">"
        ."<xsl:apply-templates select=\"root/item\"/>\n"
        ."<item php-rs-source-line-0=\"user attribute\"/></out></xsl:template>\n"
        .'<xsl:template match="item"><item><xsl:value-of select="."/></item></xsl:template>';
    file_put_contents("$dir/nested/template.xsl", $root."\n\n".$template.$close);
    file_put_contents("$dir/nested/wrapper.xsl", $root.'<xsl:include href="template.xsl"/>'.$close);
    file_put_contents("$dir/template.xsl.gz", gzencode($root.$output."\n".$template.$close));
    chdir($dir);

    $input = new DOMDocument();
    $input->loadXML('<root><item>été</item><item>hiver</item></root>');
    foreach (['nested/wrapper.xsl', 'compress.zlib://template.xsl.gz'] as $href) {
        $sheet = new DOMDocument();
        $sheet->loadXML($root.$output.'<xsl:include href="'.$href.'"/>'.$close);
        $processor = new XSLTProcessor();
        var_dump($processor->importStylesheet($sheet));
        var_dump(bin2hex($processor->transformToXML($input)));
        ob_start();
        $written = $processor->transformToURI($input, 'php://output');
        $contents = ob_get_clean();
        var_dump($written, bin2hex($contents));
        $result = $processor->transformToDoc($input);
        var_dump(bin2hex($result->saveXML()));
        foreach ($result->getElementsByTagName('*') as $element) {
            var_dump($element->tagName, $element->getLineNo());
        }
    }
} finally {
    chdir($cwd);
    unlink("$dir/template.xsl.gz");
    unlink("$dir/nested/wrapper.xsl");
    unlink("$dir/nested/template.xsl");
    rmdir("$dir/nested");
    rmdir($dir);
}
"#)
        .check(r#"bool(true)
string(298) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d31223f3e0a3c6f7574206c6162656c3d22736f75726365223e3c6974656d3ee974e93c2f6974656d3e3c6974656d3e68697665723c2f6974656d3e3c6974656d207068702d72732d736f757263652d6c696e652d303d227573657220617474726962757465222f3e3c2f6f75743e"
int(149)
string(298) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d31223f3e0a3c6f7574206c6162656c3d22736f75726365223e3c6974656d3ee974e93c2f6974656d3e3c6974656d3e68697665723c2f6974656d3e3c6974656d207068702d72732d736f757263652d6c696e652d303d227573657220617474726962757465222f3e3c2f6f75743e"
string(300) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d31223f3e0a3c6f7574206c6162656c3d22736f75726365223e3c6974656d3ee974e93c2f6974656d3e3c6974656d3e68697665723c2f6974656d3e3c6974656d207068702d72732d736f757263652d6c696e652d303d227573657220617474726962757465222f3e3c2f6f75743e0a"
string(3) "out"
int(4)
string(4) "item"
int(6)
string(4) "item"
int(6)
string(4) "item"
int(5)
bool(true)
string(298) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d31223f3e0a3c6f7574206c6162656c3d22736f75726365223e3c6974656d3ee974e93c2f6974656d3e3c6974656d3e68697665723c2f6974656d3e3c6974656d207068702d72732d736f757263652d6c696e652d303d227573657220617474726962757465222f3e3c2f6f75743e"
int(149)
string(298) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d31223f3e0a3c6f7574206c6162656c3d22736f75726365223e3c6974656d3ee974e93c2f6974656d3e3c6974656d3e68697665723c2f6974656d3e3c6974656d207068702d72732d736f757263652d6c696e652d303d227573657220617474726962757465222f3e3c2f6f75743e"
string(300) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d31223f3e0a3c6f7574206c6162656c3d22736f75726365223e3c6974656d3ee974e93c2f6974656d3e3c6974656d3e68697665723c2f6974656d3e3c6974656d207068702d72732d736f757263652d6c696e652d303d227573657220617474726962757465222f3e3c2f6f75743e0a"
string(3) "out"
int(3)
string(4) "item"
int(5)
string(4) "item"
int(5)
string(4) "item"
int(4)
"#.as_bytes(), 0);
}
