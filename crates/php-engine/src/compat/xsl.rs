#[cfg(all(feature = "ext-dom", feature = "ext-xsl"))]
#[test]
fn callbacks() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"<?xml version="1.0"?>
<out xmlns:php="http://php.net/xsl"><external>this is from another document</external></out>
Error: Invalid callback no_such_function_here, function "no_such_function_here" not found or invalid function name
"#.as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-xsl"))]
#[test]
fn fiber_callbacks() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"park:a
park:b
<?xml version="1.0"?>
<out xmlns:php="http://php.net/xsl">answer-aonly-a</out>
<?xml version="1.0"?>
<out xmlns:php="http://php.net/xsl">answer-bonly-b</out>
"#
        .as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-xsl"))]
#[test]
fn fiber_diagnostics() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"park:a
park:b
handler:2:XSLTProcessor::transformToXml(): transform complete
park:warning
continue-a
<?xml version="1.0"?>
<out xmlns:php="http://php.net/xsl">answer-a</out>
handler:2:XSLTProcessor::transformToXml(): transform complete
park:warning
continue-b
<?xml version="1.0"?>
<out xmlns:php="http://php.net/xsl">answer-b</out>
"#
        .as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-xsl"))]
#[test]
fn native_html_output() {
    // libxml 2.15 uses the short charset declaration and escapes double
    // quotes in HTML attribute values. The XML documents below are unchanged.
    let (meta, title) = if super::libxml_2_15() {
        ("charset=\"", r#""A &quot;title&quot;""#)
    } else {
        (
            r#"http-equiv="Content-Type" content="text/html; charset="#,
            r#"'A "title"'"#,
        )
    };
    let html = |charset: &str, newline: &str, initial: &[u8]| {
        use std::fmt::Write;
        let start = format!(
            r#"<HTML>{newline}<head>{newline}<meta {meta}{charset}">{newline}<title>Test</title>{newline}</head>{newline}<body><div>{newline}<input checked><br><p>"#
        );
        let end = format!(
            r#"lodie</p>{newline}<script>x < y & z</script><a href="https://example.test/caf%C3%A9%20menu" title={title}>Link</a><custom></custom>{newline}</div></body>{newline}</HTML>
"#
        );
        let bytes = [start.as_bytes(), initial, end.as_bytes()].concat();
        let mut encoded = String::new();
        for byte in &bytes {
            write!(encoded, "{byte:02x}").unwrap();
        }
        format!(
            "bool(true)\nstring({}) \"{encoded}\"\nint({})\n",
            encoded.len(),
            bytes.len()
        )
    };
    let default = html("UTF-8", "\n", "É".as_bytes());
    let compact = html("utf-8", "", "É".as_bytes());
    let latin1 = html("ISO-8859-1", "\n", b"\xc9");
    let expected = [
        &default,
        r#"bool(true)
int(13)
string(3) "1.0"
bool(false)
NULL
int(0)
string(530) "3c3f786d6c2076657273696f6e3d22312e30223f3e0a3c48544d4c3e3c686561643e3c7469746c653e546573743c2f7469746c653e3c2f686561643e3c626f64793e3c6469763e3c696e70757420636865636b65643d22636865636b6564222f3e3c62722f3e3c703e26237843393b6c6f6469653c2f703e3c7363726970743e7820266c743b20792026616d703b207a3c2f7363726970743e3c6120687265663d2268747470733a2f2f6578616d706c652e746573742f63616626237845393b206d656e7522207469746c653d2241202671756f743b7469746c652671756f743b223e4c696e6b3c2f613e3c637573746f6d2f3e3c2f6469763e3c2f626f64793e3c2f48544d4c3e0a"
"#,
        &default,
        r#"bool(true)
int(13)
NULL
bool(true)
NULL
int(0)
string(564) "3c3f786d6c2076657273696f6e3d22312e3022207374616e64616c6f6e653d22796573223f3e0a3c48544d4c3e3c686561643e3c7469746c653e546573743c2f7469746c653e3c2f686561643e3c626f64793e3c6469763e3c696e70757420636865636b65643d22636865636b6564222f3e3c62722f3e3c703e26237843393b6c6f6469653c2f703e3c7363726970743e7820266c743b20792026616d703b207a3c2f7363726970743e3c6120687265663d2268747470733a2f2f6578616d706c652e746573742f63616626237845393b206d656e7522207469746c653d2241202671756f743b7469746c652671756f743b223e4c696e6b3c2f613e3c637573746f6d2f3e3c2f6469763e3c2f626f64793e3c2f48544d4c3e0a"
"#,
        &compact,
        r#"bool(true)
int(13)
NULL
bool(true)
string(5) "utf-8"
int(0)
string(582) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d227574662d3822207374616e64616c6f6e653d22796573223f3e0a3c48544d4c3e3c686561643e3c7469746c653e546573743c2f7469746c653e3c2f686561643e3c626f64793e3c6469763e3c696e70757420636865636b65643d22636865636b6564222f3e3c62722f3e3c703ec3896c6f6469653c2f703e3c7363726970743e7820266c743b20792026616d703b207a3c2f7363726970743e3c6120687265663d2268747470733a2f2f6578616d706c652e746573742f636166c3a9206d656e7522207469746c653d2241202671756f743b7469746c652671756f743b223e4c696e6b3c2f613e3c637573746f6d2f3e3c2f6469763e3c2f626f64793e3c2f48544d4c3e0a"
"#,
        &latin1,
        r#"bool(true)
int(13)
NULL
bool(true)
string(10) "ISO-8859-1"
int(0)
string(588) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d3122207374616e64616c6f6e653d22796573223f3e0a3c48544d4c3e3c686561643e3c7469746c653e546573743c2f7469746c653e3c2f686561643e3c626f64793e3c6469763e3c696e70757420636865636b65643d22636865636b6564222f3e3c62722f3e3c703ec96c6f6469653c2f703e3c7363726970743e7820266c743b20792026616d703b207a3c2f7363726970743e3c6120687265663d2268747470733a2f2f6578616d706c652e746573742f636166e9206d656e7522207469746c653d2241202671756f743b7469746c652671756f743b223e4c696e6b3c2f613e3c637573746f6d2f3e3c2f6469763e3c2f626f64793e3c2f48544d4c3e0a"
"#,
    ].concat();
    super::assert_php(
        r#"<?php
// requires: xsl

$input = new DOMDocument();
$input->loadXML('<root><name>Élodie</name></root>');

foreach ([
    '',
    '<xsl:output method="html"/>',
    '<xsl:output method="html" encoding="utf-8" indent="no"/>',
    '<xsl:output method="html" encoding="ISO-8859-1" indent="yes"/>',
] as $output) {
    $stylesheet = new DOMDocument();
    $stylesheet->loadXML(
        '<xsl:stylesheet xmlns:xsl="http://www.w3.org/1999/XSL/Transform" version="1.0">'
        . $output . <<<'XML'
        <xsl:template match="/">
          <HTML><head><title>Test</title></head><body><div>
            <input checked="checked"/><br/>
            <p><xsl:value-of select="/root/name"/></p>
            <script>x &lt; y &amp; z</script>
            <a href="https://example.test/café menu" title="A &quot;title&quot;">Link</a><custom/>
          </div></body></HTML>
        </xsl:template></xsl:stylesheet>
        XML
    );
    $processor = new XSLTProcessor();
    var_dump($processor->importStylesheet($stylesheet));
    $html = $processor->transformToXML($input);
    var_dump(bin2hex($html));
    $uri = 'php://output';
    ob_start();
    $size = $processor->transformToURI($input, $uri);
    var_dump($size, ob_get_clean() === $html);
    $doc = $processor->transformToDoc($input);
    var_dump($doc->nodeType, $doc->xmlVersion, $doc->xmlStandalone, $doc->encoding);
    var_dump($doc->getElementsByTagName('meta')->length, bin2hex($doc->saveXML()));
}
"#,
        expected.as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-xsl"))]
#[test]
fn native_named_templates() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"bool(true)
<?xml version="1.0"?>
<out><heading>default</heading><entry><value>A</value><value>A</value></entry><entry><value>B</value><value>B</value></entry></out>
<?xml version="1.0"?>
<out><heading>changed</heading><entry><value>A</value><value>A</value></entry><entry><value>B</value><value>B</value></entry></out>
int(154)
string(1) "A"
int(16)
string(1) "A"
int(16)
string(1) "B"
int(16)
string(1) "B"
int(16)
"#.as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-xsl"))]
#[test]
fn native_transform() {
    let (attributes, parameters, standalone) = if super::libxml_2_15() {
        (
            r#"string(136) "<?xml version="1.0"?>
<result z="é文" a="&quot;'&amp;&lt;&gt;&#9;&#10;&#13;" empty=""><item third="3" second="2" first="1"/></result>
"
<?xml version="1.0"?>
<result z="é文" a="&quot;'&amp;&lt;&gt;&#9;&#10;&#13;" empty=""><item third="3" second="2" first="1"/></result>
int(136)
"#,
            r#"string(174) "<?xml version="1.0"?>
<result first="Aé" missing="" braces="{start}-one&amp;two-{end}"><item id="one&amp;two" label="item: Aé"/><item id="three" label="item: B"/></result>
"
<?xml version="1.0"?>
<result first="Aé" missing="" braces="{start}-one&amp;two-{end}"><item id="one&amp;two" label="item: Aé"/><item id="three" label="item: B"/></result>
int(174)
"#,
            r#"string(132) "3c3f786d6c2076657273696f6e3d22312e3122207374616e64616c6f6e653d226e6f223f3e0a3c68746d6c20613d22c3a9e282ac223ec3a9e282ac3c2f68746d6c3e"
int(66)
string(132) "3c3f786d6c2076657273696f6e3d22312e3122207374616e64616c6f6e653d226e6f223f3e0a3c68746d6c20613d22c3a9e282ac223ec3a9e282ac3c2f68746d6c3e"
"#,
        )
    } else {
        (
            r#"string(145) "<?xml version="1.0"?>
<result z="&#xE9;&#x6587;" a="&quot;'&amp;&lt;&gt;&#9;&#10;&#13;" empty=""><item third="3" second="2" first="1"/></result>
"
<?xml version="1.0"?>
<result z="&#xE9;&#x6587;" a="&quot;'&amp;&lt;&gt;&#9;&#10;&#13;" empty=""><item third="3" second="2" first="1"/></result>
int(145)
"#,
            r#"string(182) "<?xml version="1.0"?>
<result first="A&#xE9;" missing="" braces="{start}-one&amp;two-{end}"><item id="one&amp;two" label="item: A&#xE9;"/><item id="three" label="item: B"/></result>
"
<?xml version="1.0"?>
<result first="A&#xE9;" missing="" braces="{start}-one&amp;two-{end}"><item id="one&amp;two" label="item: A&#xE9;"/><item id="three" label="item: B"/></result>
int(182)
"#,
            r#"string(150) "3c3f786d6c2076657273696f6e3d22312e3122207374616e64616c6f6e653d226e6f223f3e0a3c68746d6c20613d2226237845393b262378323041433b223ec3a9e282ac3c2f68746d6c3e"
int(75)
string(150) "3c3f786d6c2076657273696f6e3d22312e3122207374616e64616c6f6e653d226e6f223f3e0a3c68746d6c20613d2226237845393b262378323041433b223ec3a9e282ac3c2f68746d6c3e"
"#,
        )
    };
    super::assert_php(
        r#"<?php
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
"#,
        [
            "bool(true)\n<?xml version=\"1.0\"?>\n<out><first>A</first><item>A</item><item>B</item></out>\n<?xml version=\"1.0\"?>\n<out><first>A</first><item>A</item><item>B</item></out>\nint(78)\nstring(78) \"<?xml version=\"1.0\"?>\n<out><first>A</first><item>A</item><item>B</item></out>\n\"\nNULL\nNULL\nint(3)\nint(0)\nbool(true)\n<?xml version=\"1.0\"?>\nA\nstring(24) \"<?xml version=\"1.0\"?>\nA\n\"\nint(0)\n<?xml version=\"1.0\"?>\nchanged\nbool(true)\n<?xml version=\"1.0\"?>\n<report><entry>before<label>A</label>after</entry><entry><label>B</label></entry></report>\nint(4)\nbool(true)\n<?xml version=\"1.0\"?>\n<out>default</out>\n<?xml version=\"1.0\"?>\n<out>a'\"&amp;&lt;&gt;&#13;\né</out>\nstring(10) \"a'\"&<>\r\né\"\n<?xml version=\"1.0\"?>\n<out>a'\"&amp;&lt;&gt;&#13;\né</out>\nint(58)\n<?xml version=\"1.0\"?>\n<out>defaulté</out>\n<?xml version=\"1.0\"?>\n<out>default</out>\nbool(true)\n<?xml version=\"1.0\"?>\nliteral {&lt;}: plain|outer|inner\n<?xml version=\"1.0\"?>\nliteral {&lt;}: unqualified|first|second\nstring(37) \"literal {<}: unqualified|first|second\"\n<?xml version=\"1.0\"?>\nliteral {&lt;}: unqualified|first|second\nint(63)\n<?xml version=\"1.0\"?>\nliteral {&lt;}: unqualified|outer|second\nbool(true)\n",
            attributes,
            "string(145) \"<?xml version=\"1.0\"?>\n<result z=\"&#xE9;&#x6587;\" a=\"&quot;'&amp;&lt;&gt;&#9;&#10;&#13;\" empty=\"\"><item third=\"3\" second=\"2\" first=\"1\"/></result>\n\"\nstring(8) \"\"'&<>\t\n\r\"\nbool(true)\n",
            parameters,
            r#"string(182) "<?xml version="1.0"?>
<result first="A&#xE9;" missing="" braces="{start}-one&amp;two-{end}"><item id="one&amp;two" label="item: A&#xE9;"/><item id="three" label="item: B"/></result>
"
string(21) "{start}-one&two-{end}"
bool(true)
string(136) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d227574662d38223f3e0a3c68746d6c20613d22c3a9e282ac223ec3a9e282ac3c2f68746d6c3e0a"
int(68)
string(136) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d227574662d38223f3e0a3c68746d6c20613d22c3a9e282ac223ec3a9e282ac3c2f68746d6c3e0a"
string(5) "utf-8"
string(3) "1.0"
bool(false)
string(136) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d227574662d38223f3e0a3c68746d6c20613d22c3a9e282ac223ec3a9e282ac3c2f68746d6c3e0a"
bool(true)
string(192) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d3122207374616e64616c6f6e653d22796573223f3e0a3c68746d6c20613d22e92623383336343b223ee92623383336343b3c2f68746d6c3e0a"
int(96)
string(192) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d3122207374616e64616c6f6e653d22796573223f3e0a3c68746d6c20613d22e92623383336343b223ee92623383336343b3c2f68746d6c3e0a"
string(10) "ISO-8859-1"
string(3) "1.0"
bool(false)
string(158) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d31223f3e0a3c68746d6c20613d22e92623383336343b223ee92623383336343b3c2f68746d6c3e0a"
bool(true)
string(90) "3c68746d6c20613d2226233233333b2623383336343b223e26233233333b2623383336343b3c2f68746d6c3e0a"
int(45)
string(90) "3c68746d6c20613d2226233233333b2623383336343b223e26233233333b2623383336343b3c2f68746d6c3e0a"
string(8) "US-ASCII"
string(3) "1.0"
bool(false)
string(174) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2255532d4153434949223f3e0a3c68746d6c20613d2226233233333b2623383336343b223e26233233333b2623383336343b3c2f68746d6c3e0a"
bool(true)
"#,
            standalone,
            r#"NULL
string(3) "1.1"
bool(false)
string(138) "3c3f786d6c2076657273696f6e3d22312e31223f3e0a3c68746d6c20613d2226237845393b262378323041433b223e26237845393b262378323041433b3c2f68746d6c3e0a"
bool(true)
string(178) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d31223f3e0a3c6c6973743e3c6c696e653e412042203c2f6c696e653e3c6c696e653ee9203c2f6c696e653e3c2f6c6973743e"
int(89)
string(178) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d31223f3e0a3c6c6973743e3c6c696e653e412042203c2f6c696e653e3c6c696e653ee9203c2f6c696e653e3c2f6c6973743e"
string(180) "3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d31223f3e0a3c6c6973743e3c6c696e653e412042203c2f6c696e653e3c6c696e653ee9203c2f6c696e653e3c2f6c6973743e0a"
string(91) "<?xml version="1.0"?>
<list><item>override &amp; "quote"</item><item key="second"/></list>
"
string(91) "<?xml version="1.0"?>
<list><item>override &amp; "quote"</item><item key="second"/></list>
"
int(5)
int(0)
int(6)
int(1)
bool(true)
string(202) "<?xml version="1.0"?>
<result><case><flag-present/><flag-different/><match>first</match></case><case><flag-missing/><match>second</match></case><case><flag-present/><match>other</match></case></result>
"
<?xml version="1.0"?>
<result><case><flag-present/><flag-different/><match>first</match></case><case><flag-missing/><match>second</match></case><case><flag-present/><match>other</match></case></result>
int(202)
string(202) "<?xml version="1.0"?>
<result><case><flag-present/><flag-different/><match>first</match></case><case><flag-missing/><match>second</match></case><case><flag-present/><match>other</match></case></result>
"
string(5) "first"
int(11)
string(6) "second"
int(12)
string(5) "other"
int(13)
"#,
        ].concat().as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-xsl")]
#[test]
fn properties() {
    super::assert_php(
        r#"<?php
// requires: xsl
$p = new XSLTProcessor();
var_dump($p->maxTemplateDepth > 0, $p->maxTemplateVars > 0);
$p->maxTemplateDepth = 10;
var_dump($p->maxTemplateDepth);

try {
    $p->maxTemplateDepth = -1;
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
var_dump($p->maxTemplateDepth);

try {
    $p->maxTemplateVars = -1;
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

// the two limits have no property slot: a compound write is refused
try {
    $p->maxTemplateDepth += 1;
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

try {
    unset($p->maxTemplateVars);
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

var_dump($p->getSecurityPrefs() === XSL_SECPREF_DEFAULT);
var_dump($p->setSecurityPrefs(XSL_SECPREF_NONE));
var_dump($p->getSecurityPrefs());
var_dump($p->hasExsltSupport());
"#,
        r#"bool(true)
bool(true)
int(10)
ValueError: XSLTProcessor::$maxTemplateDepth must be greater than or equal to 0
int(10)
ValueError: XSLTProcessor::$maxTemplateVars must be greater than or equal to 0
Error: Cannot unset XSLTProcessor::$maxTemplateVars
bool(true)
int(44)
int(0)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-xsl")]
#[test]
fn registration() {
    super::assert_php(
        r#"<?php
// requires: xsl
var_dump(extension_loaded('xsl'));
var_dump(in_array('xsl', get_loaded_extensions(), true));
var_dump(phpversion('xsl'));
var_dump(get_extension_funcs('xsl'));
$r = new ReflectionExtension('xsl');
var_dump($r->getVersion());
var_dump($r->getName());
var_dump((new ReflectionClass('XSLTProcessor'))->getExtensionName());
var_dump(LIBXSLT_DOTTED_VERSION);
var_dump(XSL_SECPREF_DEFAULT, XSL_CLONE_NEVER);
"#,
        r#"bool(true)
bool(true)
string(10) "8.5.14-dev"
bool(false)
string(10) "8.5.14-dev"
string(3) "xsl"
string(3) "xsl"
string(6) "1.1.35"
int(44)
int(-1)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-xsl"))]
#[test]
fn transform() {
    super::assert_php(
        r#"<?php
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
"#,
        r#"bool(true)

Fatal error: Uncaught TypeError: strtoupper(): Argument #1 ($string) must be of type string, array given in /case.php:24
Stack trace:
#0 [internal function]: strtoupper(Array)
#1 /case.php(24): XSLTProcessor->transformToXml(Object(DOMDocument))
#2 {main}
  thrown in /case.php on line 24
"#.as_bytes(),
        255,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-xsl"))]
#[test]
fn transform_to_uri() {
    super::assert_php(
        r#"<?php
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
"#,
        b"<html><body>\n<tr><td>bob</td></tr>\n<tr><td>joe</td></tr>\n</body></html>\nint(72)\n",
        0,
    );
}
