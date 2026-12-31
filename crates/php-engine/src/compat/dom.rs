#[cfg(feature = "ext-dom")]
#[test]
fn append_without_argument() {
    super::assert_php(
        r#"<?php
// `append()` with no argument still builds the temporary document fragment the
// spec's node list produces. That fragment never carries a wrapper, so the
// `node->_private == NULL` test in `php_dom_shim_free_temp_fragment` ("not a
// caller-provided node") must release it: without that, every zero-argument
// call leaks one fragment, which shows as RSS growth in a long loop.
function call($label, $f) {
    try { $f(); echo "$label ok\n"; }
    catch (Throwable $e) { echo "$label ", get_class($e), ": ", $e->getMessage(), "\n"; }
}
$doc = new DOMDocument();
$doc->loadXML('<r><a/><b/></r>');
$root = $doc->documentElement;

call('element append()', function () use ($root) { $root->append(); });
call('element prepend()', function () use ($root) { $root->prepend(); });
echo 'after element ops: ', $root->childNodes->length, "\n";

// a fragment held by a PHP variable: the wrapper exists, the call adds nothing
$frag = $doc->createDocumentFragment();
call('fragment append()', function () use ($frag) { $frag->append(); });
call('fragment prepend()', function () use ($frag) { $frag->prepend(); });
echo 'held fragment children: ', $frag->childNodes->length, "\n";

// a fragment with no wrapper of its own
call('unheld fragment append()', function () use ($doc) {
    $doc->createDocumentFragment()->append();
});

// a child-node method with no argument must not touch the tree either
call('child after()', function () use ($root) {
    $b = $root->lastChild;
    $b->after();
    $b->before();
    $b->replaceWith();
});
echo $root->childNodes->length, ' ', $root->textContent, "\n";

// the empty temporary must leave the tree alone
$root->append();
$root->prepend();
$root->replaceChildren();
echo $doc->saveXML();
echo 'final children: ', $root->childNodes->length, "\n";
"#,
        b"element append() ok\nelement prepend() ok\nafter element ops: 2\nfragment append() ok\nfragment prepend() ok\nheld fragment children: 0\nunheld fragment append() ok\nchild after() ok\n1 \n<?xml version=\"1.0\"?>\n<r/>\nfinal children: 0\n",
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn fragment_append_after_load_xml_identity() {
    super::assert_php(
        r#"<?php
// A node wrapper is looked up from the node, and libxml2 reuses a freed node's
// address at once. `loadXML()` frees the document node the constructor left
// behind: whenever `createTextNode()` then landed on that address it was
// handed the previous document's wrapper (~17% of runs), so `append()` named a
// DOMDocument and threw Hierarchy Request Error. The rounds below repeat the
// constructor/load/replace cycle so a stale entry is very likely to show.
for ($round = 0; $round < 200; $round++) {
	$document = new DOMDocument();
	$document->loadXML('<root/>');
	$docid = spl_object_id($document);
	$sut = $document->createDocumentFragment();
	for ($i = 0; $i < 10; $i++) {
		$textNode = $document->createTextNode("Node$i");
		if (spl_object_id($textNode) === $docid) {
			echo "BUG: createTextNode returned the document\n";
		}
		$sut->append($textNode);
	}
	$document->documentElement->append($sut);
}
echo "ok\n";
"#,
        b"ok\n",
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn is_equal_node_entity_notation() {
    super::assert_php(
        r#"<?php
// requires: dom

function doc(string $subset): DOMDocument {
    $doc = new DOMDocument;
    $doc->loadXML('<!DOCTYPE root [' . $subset . ']><root/>');
    return $doc;
}

$a = doc('<!ENTITY bar "<bar>x</bar>"><!ENTITY foo "<foo/>"><!NOTATION n SYSTEM "t.dtd">');
$b = doc('<!ENTITY bar "<bar>y</bar>"><!ENTITY foo "<foo2/>"><!NOTATION m SYSTEM "t.dtd">');

// Entity declarations compare names and IDs, not replacement text.
var_dump($a->doctype->entities->getNamedItem('bar')->isEqualNode($b->doctype->entities->getNamedItem('bar')));
var_dump($a->doctype->entities->getNamedItem('foo')->isEqualNode($b->doctype->entities->getNamedItem('foo')));
var_dump($a->doctype->entities->getNamedItem('foo')->isEqualNode($b->doctype->entities->getNamedItem('bar')));
// Notations compare names too.
var_dump($a->doctype->notations->getNamedItem('n')->isEqualNode($b->doctype->notations->getNamedItem('m')));
"#,
        b"bool(true)\nbool(true)\nbool(false)\nbool(false)\n",
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn modern_document_id_cache() {
    super::assert_php(
        r#"<?php

function showIds(Dom\HTMLDocument $document): void
{
    foreach (['hidden', 'shared', 'detached'] as $id) {
        var_dump($document->getElementById($id)?->textContent);
    }
}

foreach ([0, Dom\HTML_NO_DEFAULT_NS] as $flags) {
    $document = Dom\HTMLDocument::createFromString(
        '<!doctype html><template><b id="hidden">hidden</b></template>'
        . '<p id="shared">first</p><p id="shared">second</p>',
        $flags
    );
    showIds($document);
    showIds(clone $document);
    showIds($document->cloneNode(true));

    $detached = $document->createElement('b');
    $detached->textContent = 'new';
    $detached->setAttribute('id', 'detached');
    showIds($document);
    $document->getElementById('shared')->remove();
    $document->querySelector('body')->appendChild($detached);
    showIds($document);
}
"#,
        r#"NULL
string(5) "first"
NULL
NULL
NULL
NULL
NULL
NULL
NULL
NULL
string(5) "first"
NULL
NULL
string(6) "second"
string(3) "new"
NULL
string(5) "first"
NULL
NULL
NULL
NULL
NULL
NULL
NULL
string(6) "hidden"
string(5) "first"
NULL
string(6) "hidden"
string(6) "second"
string(3) "new"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_attlist() {
    super::assert_php(
        r#"<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!ATTLIST root first CDATA #IMPLIED p:second CDATA #REQUIRED>
<!ELEMENT root (p:child)>
<!-- between declarations -->
<!ATTLIST p:child third CDATA #IMPLIED>
<!ELEMENT p:child EMPTY>
]>
<root xmlns:p="urn:example" p:second="a  b"><p:child third="  c  "/></root>
XML;

$legacy = new DOMDocument;
$legacy->loadXML($xml);
$modern = Dom\XMLDocument::createFromString($xml);
foreach ([$legacy, $modern] as $document) {
    $root = $document->documentElement;
    var_dump($document->doctype->internalSubset, $root->hasAttribute('first'),
        $root->getAttributeNS('urn:example', 'second'), $root->firstChild->getAttribute('third'),
        $root->getLineNo());
    echo $document->saveXML(), "\n";
}
echo simplexml_load_string($xml)->asXML();

libxml_use_internal_errors(true);
$legacy->loadXML('<!DOCTYPE r [<!ATTLIST r xml:id CDATA #IMPLIED>]><r xml:id="value"/>');
foreach (libxml_get_errors() as $error) {
    var_dump($error->code);
}
libxml_clear_errors();

$legacy->loadXML('<r xml:space="invalid"/>');
foreach (libxml_get_errors() as $error) {
    var_dump($error->code);
}
libxml_clear_errors();
"#,
        r#"string(198) "<!ATTLIST root first CDATA #IMPLIED>
<!ATTLIST root p:second CDATA #REQUIRED>
<!ELEMENT root (p:child)>
<!-- between declarations --><!ATTLIST p:child third CDATA #IMPLIED>
<!ELEMENT p:child EMPTY>
"
bool(false)
string(4) "a  b"
string(5) "  c  "
int(8)
<?xml version="1.0"?>
<!DOCTYPE root [
<!ATTLIST root first CDATA #IMPLIED>
<!ATTLIST root p:second CDATA #REQUIRED>
<!ELEMENT root (p:child)>
<!-- between declarations --><!ATTLIST p:child third CDATA #IMPLIED>
<!ELEMENT p:child EMPTY>
]>
<root xmlns:p="urn:example" p:second="a  b"><p:child third="  c  "/></root>

string(198) "<!ATTLIST root first CDATA #IMPLIED>
<!ATTLIST root p:second CDATA #REQUIRED>
<!ELEMENT root (p:child)>
<!-- between declarations --><!ATTLIST p:child third CDATA #IMPLIED>
<!ELEMENT p:child EMPTY>
"
bool(false)
string(4) "a  b"
string(5) "  c  "
int(8)
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root [
<!ATTLIST root first CDATA #IMPLIED>
<!ATTLIST root p:second CDATA #REQUIRED>
<!ELEMENT root (p:child)>
<!-- between declarations --><!ATTLIST p:child third CDATA #IMPLIED>
<!ELEMENT p:child EMPTY>
]>
<root xmlns:p="urn:example" p:second="a  b"><p:child third="  c  "/></root>
<?xml version="1.0"?>
<!DOCTYPE root [
<!ATTLIST root first CDATA #IMPLIED>
<!ATTLIST root p:second CDATA #REQUIRED>
<!ELEMENT root (p:child)>
<!-- between declarations --><!ATTLIST p:child third CDATA #IMPLIED>
<!ELEMENT p:child EMPTY>
]>
<root xmlns:p="urn:example" p:second="a  b"><p:child third="  c  "/></root>
int(540)
int(102)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_attribute_entities() {
    super::assert_php(
        r#"<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY greeting 'héllo world'>
<!ENTITY empty ''>
]>
<root xmlns:p="urn:example" single="&greeting;"
      p:mixed="first
&greeting;&#10;&amp;&empty;last" plain="&#65;&amp;">
    &greeting;
</root>
XML;

$legacy = new DOMDocument;
$legacy->loadXML($xml);
$modern = Dom\XMLDocument::createFromString($xml);
foreach ([$legacy, $modern] as $document) {
    $root = $document->documentElement;
    foreach (['single', 'p:mixed', 'plain'] as $name) {
        $attribute = $root->getAttributeNode($name);
        var_dump($attribute->value, $attribute->childNodes->length);
        foreach ($attribute->childNodes as $child) {
            var_dump($child->nodeType, $child->nodeName, $child->nodeValue, $child->getLineNo());
            if ($child->nodeType === XML_ENTITY_REF_NODE) {
                var_dump($child->firstChild?->firstChild?->nodeValue);
            }
        }
    }
    echo $document->saveXML(), "\n";
}
$simple = simplexml_load_string($xml);
var_dump((string) $simple['single'], (string) $simple->attributes('urn:example')['mixed']);
echo $simple->asXML();
"#,
        r##"string(12) "héllo world"
int(1)
int(5)
string(8) "greeting"
NULL
int(-1)
string(12) "héllo world"
string(24) "first héllo world
&last"
int(5)
int(3)
string(5) "#text"
string(6) "first "
int(0)
int(5)
string(8) "greeting"
NULL
int(0)
string(12) "héllo world"
int(3)
string(5) "#text"
string(2) "
&"
int(0)
int(5)
string(5) "empty"
NULL
int(0)
NULL
int(3)
string(5) "#text"
string(4) "last"
int(0)
string(2) "A&"
int(1)
int(3)
string(5) "#text"
string(2) "A&"
int(0)
<?xml version="1.0"?>
<!DOCTYPE root [
<!ENTITY greeting "héllo world">
<!ENTITY empty "">
]>
<root xmlns:p="urn:example" single="&greeting;" p:mixed="first &greeting;&#10;&amp;&empty;last" plain="A&amp;">
    &greeting;
</root>

string(12) "héllo world"
int(1)
int(5)
string(8) "greeting"
NULL
int(-1)
string(12) "héllo world"
string(24) "first héllo world
&last"
int(5)
int(3)
string(5) "#text"
string(6) "first "
int(0)
int(5)
string(8) "greeting"
NULL
int(0)
string(12) "héllo world"
int(3)
string(5) "#text"
string(2) "
&"
int(0)
int(5)
string(5) "empty"
NULL
int(0)
NULL
int(3)
string(5) "#text"
string(4) "last"
int(0)
string(2) "A&"
int(1)
int(3)
string(5) "#text"
string(2) "A&"
int(0)
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root [
<!ENTITY greeting "héllo world">
<!ENTITY empty "">
]>
<root xmlns:p="urn:example" single="&greeting;" p:mixed="first &greeting;&#10;&amp;&empty;last" plain="A&amp;">
    &greeting;
</root>
string(12) "héllo world"
string(24) "first héllo world
&last"
<?xml version="1.0"?>
<!DOCTYPE root [
<!ENTITY greeting "héllo world">
<!ENTITY empty "">
]>
<root xmlns:p="urn:example" single="&greeting;" p:mixed="first &greeting;&#10;&amp;&empty;last" plain="A&amp;">
    &greeting;
</root>
"##.as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_default_attlist() {
    super::assert_php(
        r#"<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE r [
<!ATTLIST r a CDATA "  first   value  " values NMTOKENS "  one     two "
            fixed CDATA #FIXED "from DTD" p:flag ( on | off ) "on"
            empty CDATA "">
]>
<r xmlns:p="urn:test" explicit="present" fixed="override"/>
XML;

foreach ([0, LIBXML_DTDATTR] as $flags) {
    $legacy = new DOMDocument;
    $legacy->loadXML($xml, $flags);
    $modern = Dom\XMLDocument::createFromString($xml, $flags);
    foreach ([$legacy, $modern] as $document) {
        $root = $document->documentElement;
        var_dump($document->doctype->internalSubset, $root->getAttribute('a'),
            $root->getAttribute('values'), $root->getAttribute('fixed'),
            $root->getAttributeNS('urn:test', 'flag'), $root->hasAttribute('empty'),
            $root->attributes->length);
        echo $document->saveXML(), "\n";
    }
    echo simplexml_load_string($xml, options: $flags)->asXML();
}
"#,
        r#"string(187) "<!ATTLIST r a CDATA "  first   value  ">
<!ATTLIST r values NMTOKENS "one two">
<!ATTLIST r fixed CDATA #FIXED "from DTD">
<!ATTLIST r p:flag (on | off) "on">
<!ATTLIST r empty CDATA "">
"
string(17) "  first   value  "
string(7) "one two"
string(8) "override"
string(2) "on"
bool(true)
int(2)
<?xml version="1.0"?>
<!DOCTYPE r [
<!ATTLIST r a CDATA "  first   value  ">
<!ATTLIST r values NMTOKENS "one two">
<!ATTLIST r fixed CDATA #FIXED "from DTD">
<!ATTLIST r p:flag (on | off) "on">
<!ATTLIST r empty CDATA "">
]>
<r xmlns:p="urn:test" explicit="present" fixed="override"/>

string(187) "<!ATTLIST r a CDATA "  first   value  ">
<!ATTLIST r values NMTOKENS "one two">
<!ATTLIST r fixed CDATA #FIXED "from DTD">
<!ATTLIST r p:flag (on | off) "on">
<!ATTLIST r empty CDATA "">
"
NULL
NULL
string(8) "override"
NULL
bool(false)
int(3)
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE r [
<!ATTLIST r a CDATA "  first   value  ">
<!ATTLIST r values NMTOKENS "one two">
<!ATTLIST r fixed CDATA #FIXED "from DTD">
<!ATTLIST r p:flag (on | off) "on">
<!ATTLIST r empty CDATA "">
]>
<r xmlns:p="urn:test" explicit="present" fixed="override"/>
<?xml version="1.0"?>
<!DOCTYPE r [
<!ATTLIST r a CDATA "  first   value  ">
<!ATTLIST r values NMTOKENS "one two">
<!ATTLIST r fixed CDATA #FIXED "from DTD">
<!ATTLIST r p:flag (on | off) "on">
<!ATTLIST r empty CDATA "">
]>
<r xmlns:p="urn:test" explicit="present" fixed="override"/>
string(187) "<!ATTLIST r a CDATA "  first   value  ">
<!ATTLIST r values NMTOKENS "one two">
<!ATTLIST r fixed CDATA #FIXED "from DTD">
<!ATTLIST r p:flag (on | off) "on">
<!ATTLIST r empty CDATA "">
"
string(17) "  first   value  "
string(7) "one two"
string(8) "override"
string(2) "on"
bool(true)
int(6)
<?xml version="1.0"?>
<!DOCTYPE r [
<!ATTLIST r a CDATA "  first   value  ">
<!ATTLIST r values NMTOKENS "one two">
<!ATTLIST r fixed CDATA #FIXED "from DTD">
<!ATTLIST r p:flag (on | off) "on">
<!ATTLIST r empty CDATA "">
]>
<r xmlns:p="urn:test" explicit="present" fixed="override" a="  first   value  " values="one two" p:flag="on" empty=""/>

string(187) "<!ATTLIST r a CDATA "  first   value  ">
<!ATTLIST r values NMTOKENS "one two">
<!ATTLIST r fixed CDATA #FIXED "from DTD">
<!ATTLIST r p:flag (on | off) "on">
<!ATTLIST r empty CDATA "">
"
string(17) "  first   value  "
string(7) "one two"
string(8) "override"
string(2) "on"
bool(true)
int(7)
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE r [
<!ATTLIST r a CDATA "  first   value  ">
<!ATTLIST r values NMTOKENS "one two">
<!ATTLIST r fixed CDATA #FIXED "from DTD">
<!ATTLIST r p:flag (on | off) "on">
<!ATTLIST r empty CDATA "">
]>
<r xmlns:p="urn:test" explicit="present" fixed="override" a="  first   value  " values="one two" p:flag="on" empty=""/>
<?xml version="1.0"?>
<!DOCTYPE r [
<!ATTLIST r a CDATA "  first   value  ">
<!ATTLIST r values NMTOKENS "one two">
<!ATTLIST r fixed CDATA #FIXED "from DTD">
<!ATTLIST r p:flag (on | off) "on">
<!ATTLIST r empty CDATA "">
]>
<r xmlns:p="urn:test" explicit="present" fixed="override" a="  first   value  " values="one two" p:flag="on" empty=""/>
"#.as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_default_references() {
    let expected = r##"string(179) "<!ENTITY e "hello">
<!ATTLIST r a CDATA "x&#38;y">
<!ATTLIST r b CDATA "x&#38;y">
<!ATTLIST r c CDATA "<>'&quot;">
<!ATTLIST r d CDATA "pre&e;post">
<!ATTLIST r w NMTOKENS "a b">
"
string(7) "x&#38;y"
string(7) "x&#38;y"
string(4) "<>'""
string(10) "pre&e;post"
string(3) "a b"
<?xml version="1.0"?>
<!DOCTYPE r [
<!ENTITY e "hello">
<!ATTLIST r a CDATA "x&#38;y">
<!ATTLIST r b CDATA "x&#38;y">
<!ATTLIST r c CDATA "<>'&quot;">
<!ATTLIST r d CDATA "pre&e;post">
<!ATTLIST r w NMTOKENS "a b">
]>
<r/>

string(179) "<!ENTITY e "hello">
<!ATTLIST r a CDATA "x&#38;y">
<!ATTLIST r b CDATA "x&#38;y">
<!ATTLIST r c CDATA "<>'&quot;">
<!ATTLIST r d CDATA "pre&e;post">
<!ATTLIST r w NMTOKENS "a b">
"
NULL
NULL
NULL
NULL
NULL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE r [
<!ENTITY e "hello">
<!ATTLIST r a CDATA "x&#38;y">
<!ATTLIST r b CDATA "x&#38;y">
<!ATTLIST r c CDATA "<>'&quot;">
<!ATTLIST r d CDATA "pre&e;post">
<!ATTLIST r w NMTOKENS "a b">
]>
<r/>
<?xml version="1.0"?>
<!DOCTYPE r [
<!ENTITY e "hello">
<!ATTLIST r a CDATA "x&#38;y">
<!ATTLIST r b CDATA "x&#38;y">
<!ATTLIST r c CDATA "<>'&quot;">
<!ATTLIST r d CDATA "pre&e;post">
<!ATTLIST r w NMTOKENS "a b">
]>
<r/>
string(179) "<!ENTITY e "hello">
<!ATTLIST r a CDATA "x&#38;y">
<!ATTLIST r b CDATA "x&#38;y">
<!ATTLIST r c CDATA "<>'&quot;">
<!ATTLIST r d CDATA "pre&e;post">
<!ATTLIST r w NMTOKENS "a b">
"
string(3) "x&y"
string(3) "x&y"
string(4) "<>'""
string(12) "prehellopost"
string(3) "a b"
int(3)
string(5) "#text"
string(3) "pre"
int(5)
string(1) "e"
NULL
int(3)
string(5) "#text"
string(4) "post"
<?xml version="1.0"?>
<!DOCTYPE r [
<!ENTITY e "hello">
<!ATTLIST r a CDATA "x&#38;y">
<!ATTLIST r b CDATA "x&#38;y">
<!ATTLIST r c CDATA "<>'&quot;">
<!ATTLIST r d CDATA "pre&e;post">
<!ATTLIST r w NMTOKENS "a b">
]>
<r a="x&amp;y" b="x&amp;y" c="&lt;&gt;'&quot;" d="pre&e;post" w="a b"/>

string(179) "<!ENTITY e "hello">
<!ATTLIST r a CDATA "x&#38;y">
<!ATTLIST r b CDATA "x&#38;y">
<!ATTLIST r c CDATA "<>'&quot;">
<!ATTLIST r d CDATA "pre&e;post">
<!ATTLIST r w NMTOKENS "a b">
"
string(3) "x&y"
string(3) "x&y"
string(4) "<>'""
string(12) "prehellopost"
string(3) "a b"
int(3)
string(5) "#text"
string(3) "pre"
int(5)
string(1) "e"
NULL
int(3)
string(5) "#text"
string(4) "post"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE r [
<!ENTITY e "hello">
<!ATTLIST r a CDATA "x&#38;y">
<!ATTLIST r b CDATA "x&#38;y">
<!ATTLIST r c CDATA "<>'&quot;">
<!ATTLIST r d CDATA "pre&e;post">
<!ATTLIST r w NMTOKENS "a b">
]>
<r a="x&amp;y" b="x&amp;y" c="&lt;&gt;'&quot;" d="pre&e;post" w="a b"/>
<?xml version="1.0"?>
<!DOCTYPE r [
<!ENTITY e "hello">
<!ATTLIST r a CDATA "x&#38;y">
<!ATTLIST r b CDATA "x&#38;y">
<!ATTLIST r c CDATA "<>'&quot;">
<!ATTLIST r d CDATA "pre&e;post">
<!ATTLIST r w NMTOKENS "a b">
]>
<r a="x&amp;y" b="x&amp;y" c="&lt;&gt;'&quot;" d="pre&e;post" w="a b"/>
"##;
    let expected = if super::libxml_2_15() {
        expected
            .replace(r#"string(179) "<!ENTITY"#, r#"string(197) "<!ENTITY"#)
            .replace(r#"CDATA "x&#38;y""#, r#"CDATA "x&amp;#38;y""#)
            .replace(r#"CDATA "<>'&quot;""#, r#"CDATA "&lt;&gt;'&quot;""#)
            .replace(r#"CDATA "pre&e;post""#, r#"CDATA "pre&amp;e;post""#)
    } else {
        expected.to_owned()
    };
    super::assert_php(
        r#"<?php
// requires: dom simplexml

foreach ([0, LIBXML_DTDATTR] as $flags) {
    $xml = <<<'XML'
<!DOCTYPE r [
<!ENTITY e "hello">
<!ATTLIST r a CDATA "x&amp;y" b CDATA "x&#38;y" c CDATA "&lt;&gt;&apos;&quot;" d CDATA "pre&e;post" w NMTOKENS "  a &#32; b  ">
]>
<r/>
XML;
    $doc = new DOMDocument;
    $doc->loadXML($xml, $flags);
    $modern = Dom\XMLDocument::createFromString($xml, $flags);
    foreach ([$doc, $modern] as $document) {
        var_dump($document->doctype->internalSubset);
        foreach (['a', 'b', 'c', 'd', 'w'] as $name) {
            var_dump($document->documentElement->getAttribute($name));
        }
        if ($flags) {
            $attribute = $document->documentElement->getAttributeNode('d');
            foreach ($attribute->childNodes as $child) {
                var_dump($child->nodeType, $child->nodeName, $child->nodeValue);
            }
        }
        echo $document->saveXML(), "\n";
    }
    echo simplexml_load_string($xml, options: $flags)->asXML();
}
"#,
        expected.as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_doctype() {
    super::assert_php(
        r#"<?php
// requires: dom simplexml

foreach ([
    '<!DOCTYPE root>',
    '<!DOCTYPE root SYSTEM "missing.dtd">',
    '<!DOCTYPE root PUBLIC "-//Example//DTD Test 1.0//EN" "missing.dtd">',
    "<!DOCTYPE root [\r\n  ] >",
    '<!DOCTYPE root SYSTEM "missing.dtd" []>',
    "<!DOCTYPE root [\n<!ELEMENT root ANY>\n<!ELEMENT p:child EMPTY>\n]>",
    "<!DOCTYPE root [<!-- a ] --><?p?><?q   abc ?>\n<!ELEMENT root ANY>\n<!--z\r\n-->]>",
    "<!DOCTYPE root [<?empty   ?><?data \r\n x ?>]>",
    "<!DOCTYPE root [<!ELEMENT root ( #PCDATA | a | p:b | c )*>\n<!ELEMENT a (#PCDATA)>\n<!ELEMENT c (#PCDATA)*>]>",
    '<!DOCTYPE root [<!ELEMENT root (p:a?,(b|c)+,d*)><!ELEMENT b (x|y?)+><!ELEMENT c (x?)+>]>',
] as $declaration) {
    $xml = "<!--before-->\n$declaration\n<!--after--><root/>";
    $legacy = new DOMDocument;
    $legacy->loadXML($xml);
    $modern = Dom\XMLDocument::createFromString($xml);
    foreach ([$legacy, $modern] as $document) {
        $doctype = $document->doctype;
        var_dump($doctype->name, $doctype->publicId, $doctype->systemId);
        if ($document instanceof DOMDocument) {
            var_dump($doctype->internalSubset);
        }
        var_dump($doctype->getLineNo(), $doctype->previousSibling->nodeName, $doctype->nextSibling->nodeName);
        echo $document->saveXml(), "\n";
    }
    var_dump(simplexml_load_string($xml)->getName());
}

$utf16 = "\xff\xfe" . pack('v*', ...array_values(unpack('C*',
    '<?xml version="1.0" encoding="UTF-16"?><!DOCTYPE root [<!ELEMENT root EMPTY>]><root/>'
)));
$modern = Dom\XMLDocument::createFromString($utf16);
var_dump($modern->doctype->name, $modern->charset, bin2hex($modern->saveXml()));
"#,
        r##"string(4) "root"
string(0) ""
string(0) ""
NULL
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0"?>
<!--before-->
<!DOCTYPE root>
<!--after-->
<root/>

string(4) "root"
string(0) ""
string(0) ""
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0" encoding="UTF-8"?>
<!--before--><!DOCTYPE root>
<!--after--><root/>
string(4) "root"
string(4) "root"
string(0) ""
string(11) "missing.dtd"
NULL
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0"?>
<!--before-->
<!DOCTYPE root SYSTEM "missing.dtd">
<!--after-->
<root/>

string(4) "root"
string(0) ""
string(11) "missing.dtd"
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0" encoding="UTF-8"?>
<!--before--><!DOCTYPE root SYSTEM "missing.dtd">
<!--after--><root/>
string(4) "root"
string(4) "root"
string(28) "-//Example//DTD Test 1.0//EN"
string(11) "missing.dtd"
NULL
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0"?>
<!--before-->
<!DOCTYPE root PUBLIC "-//Example//DTD Test 1.0//EN" "missing.dtd">
<!--after-->
<root/>

string(4) "root"
string(28) "-//Example//DTD Test 1.0//EN"
string(11) "missing.dtd"
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0" encoding="UTF-8"?>
<!--before--><!DOCTYPE root PUBLIC "-//Example//DTD Test 1.0//EN" "missing.dtd">
<!--after--><root/>
string(4) "root"
string(4) "root"
string(0) ""
string(0) ""
NULL
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0"?>
<!--before-->
<!DOCTYPE root>
<!--after-->
<root/>

string(4) "root"
string(0) ""
string(0) ""
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0" encoding="UTF-8"?>
<!--before--><!DOCTYPE root>
<!--after--><root/>
string(4) "root"
string(4) "root"
string(0) ""
string(11) "missing.dtd"
NULL
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0"?>
<!--before-->
<!DOCTYPE root SYSTEM "missing.dtd">
<!--after-->
<root/>

string(4) "root"
string(0) ""
string(11) "missing.dtd"
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0" encoding="UTF-8"?>
<!--before--><!DOCTYPE root SYSTEM "missing.dtd">
<!--after--><root/>
string(4) "root"
string(4) "root"
string(0) ""
string(0) ""
string(45) "<!ELEMENT root ANY>
<!ELEMENT p:child EMPTY>
"
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0"?>
<!--before-->
<!DOCTYPE root [
<!ELEMENT root ANY>
<!ELEMENT p:child EMPTY>
]>
<!--after-->
<root/>

string(4) "root"
string(0) ""
string(0) ""
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0" encoding="UTF-8"?>
<!--before--><!DOCTYPE root [
<!ELEMENT root ANY>
<!ELEMENT p:child EMPTY>
]>
<!--after--><root/>
string(4) "root"
string(4) "root"
string(0) ""
string(0) ""
string(56) "<!-- a ] --><?p?><?q abc ?><!ELEMENT root ANY>
<!--z
-->"
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0"?>
<!--before-->
<!DOCTYPE root [
<!-- a ] --><?p?><?q abc ?><!ELEMENT root ANY>
<!--z
-->]>
<!--after-->
<root/>

string(4) "root"
string(0) ""
string(0) ""
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0" encoding="UTF-8"?>
<!--before--><!DOCTYPE root [
<!-- a ] --><?p?><?q abc ?><!ELEMENT root ANY>
<!--z
-->]>
<!--after--><root/>
string(4) "root"
string(4) "root"
string(0) ""
string(0) ""
string(21) "<?empty ?><?data x ?>"
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0"?>
<!--before-->
<!DOCTYPE root>
<!--after-->
<root/>

string(4) "root"
string(0) ""
string(0) ""
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0" encoding="UTF-8"?>
<!--before--><!DOCTYPE root>
<!--after--><root/>
string(4) "root"
string(4) "root"
string(0) ""
string(0) ""
string(88) "<!ELEMENT root (#PCDATA | a | p:b | c)*>
<!ELEMENT a (#PCDATA)>
<!ELEMENT c (#PCDATA)*>
"
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0"?>
<!--before-->
<!DOCTYPE root [
<!ELEMENT root (#PCDATA | a | p:b | c)*>
<!ELEMENT a (#PCDATA)>
<!ELEMENT c (#PCDATA)*>
]>
<!--after-->
<root/>

string(4) "root"
string(0) ""
string(0) ""
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0" encoding="UTF-8"?>
<!--before--><!DOCTYPE root [
<!ELEMENT root (#PCDATA | a | p:b | c)*>
<!ELEMENT a (#PCDATA)>
<!ELEMENT c (#PCDATA)*>
]>
<!--after--><root/>
string(4) "root"
string(4) "root"
string(0) ""
string(0) ""
string(79) "<!ELEMENT root (p:a? , (b | c)+ , d*)>
<!ELEMENT b (x | y)*>
<!ELEMENT c (x)*>
"
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0"?>
<!--before-->
<!DOCTYPE root [
<!ELEMENT root (p:a? , (b | c)+ , d*)>
<!ELEMENT b (x | y)*>
<!ELEMENT c (x)*>
]>
<!--after-->
<root/>

string(4) "root"
string(0) ""
string(0) ""
int(1)
string(8) "#comment"
string(8) "#comment"
<?xml version="1.0" encoding="UTF-8"?>
<!--before--><!DOCTYPE root [
<!ELEMENT root (p:a? , (b | c)+ , d*)>
<!ELEMENT b (x | y)*>
<!ELEMENT c (x)*>
]>
<!--after--><root/>
string(4) "root"
string(4) "root"
string(6) "UTF-16"
string(364) "fffefffe3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022005500540046002d003100360022003f003e000a003c00210044004f0043005400590050004500200072006f006f00740020005b000a003c00210045004c0045004d0045004e005400200072006f006f007400200045004d005000540059003e000a005d003e000a003c0072006f006f0074002f003e00"
"##.as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_entities() {
    super::assert_php(
        r#"<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY text 'hello "world" ] >'>
<!-- between declarations -->
<!ENTITY image PUBLIC "-//Example//Image" "image.gif" NDATA gif>
<!NOTATION gif SYSTEM "viewgif">
<!ELEMENT root EMPTY>
]>
<root/>
XML;
$legacy = new DOMDocument;
$legacy->loadXML($xml);
$modern = Dom\XMLDocument::createFromString($xml);
foreach ([$legacy, $modern] as $document) {
    $doctype = $document->doctype;
    var_dump($doctype->internalSubset, $doctype->entities->length);
    foreach (['text', 'image'] as $name) {
        $entity = $doctype->entities->getNamedItem($name);
        var_dump($entity->nodeName, $entity->publicId, $entity->systemId, $entity->notationName);
        if ($name === 'image' && $document instanceof Dom\XMLDocument) {
            var_dump($entity->baseURI === $document->documentURI . 'image.gif');
        }
    }
    echo $document->saveXML(), "\n";
}
var_dump(simplexml_load_string($xml)->getName());
"#,
        r#"string(151) "<!ENTITY text 'hello "world" ] >'>
<!-- between declarations --><!ENTITY image PUBLIC "-//Example//Image" "image.gif" NDATA gif>
<!ELEMENT root EMPTY>
"
int(2)
string(4) "text"
NULL
NULL
NULL
string(5) "image"
string(17) "-//Example//Image"
string(9) "image.gif"
string(3) "gif"
<?xml version="1.0"?>
<!DOCTYPE root [
<!NOTATION gif SYSTEM "viewgif" >
<!ENTITY text 'hello "world" ] >'>
<!-- between declarations --><!ENTITY image PUBLIC "-//Example//Image" "image.gif" NDATA gif>
<!ELEMENT root EMPTY>
]>
<root/>

string(151) "<!ENTITY text 'hello "world" ] >'>
<!-- between declarations --><!ENTITY image PUBLIC "-//Example//Image" "image.gif" NDATA gif>
<!ELEMENT root EMPTY>
"
int(2)
string(4) "text"
NULL
NULL
NULL
string(5) "image"
string(17) "-//Example//Image"
string(9) "image.gif"
string(3) "gif"
bool(true)
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root [
<!NOTATION gif SYSTEM "viewgif" >
<!ENTITY text 'hello "world" ] >'>
<!-- between declarations --><!ENTITY image PUBLIC "-//Example//Image" "image.gif" NDATA gif>
<!ELEMENT root EMPTY>
]>
<root/>
string(4) "root"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_entity_character_references() {
    let expected = r#"string(118) "<!ENTITY greeting "h&#233;llo &#x1F600;">
<!ENTITY unused "&#60;child/>">
<!ATTLIST root fallback CDATA "&greeting;">
"
string(11) "héllo 😀"
string(11) "héllo 😀"
string(11) "héllo 😀"
string(10) "&greeting;"
<?xml version="1.0"?>
<!DOCTYPE root [
<!ENTITY greeting "h&#233;llo &#x1F600;">
<!ENTITY unused "&#60;child/>">
<!ATTLIST root fallback CDATA "&greeting;">
]>
<root explicit="&greeting;">&greeting;</root>

string(118) "<!ENTITY greeting "h&#233;llo &#x1F600;">
<!ENTITY unused "&#60;child/>">
<!ATTLIST root fallback CDATA "&greeting;">
"
string(11) "héllo 😀"
string(11) "héllo 😀"
string(11) "héllo 😀"
NULL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root [
<!ENTITY greeting "h&#233;llo &#x1F600;">
<!ENTITY unused "&#60;child/>">
<!ATTLIST root fallback CDATA "&greeting;">
]>
<root explicit="&greeting;">&greeting;</root>
<?xml version="1.0"?>
<!DOCTYPE root [
<!ENTITY greeting "h&#233;llo &#x1F600;">
<!ENTITY unused "&#60;child/>">
<!ATTLIST root fallback CDATA "&greeting;">
]>
<root explicit="&greeting;">&greeting;</root>
string(118) "<!ENTITY greeting "h&#233;llo &#x1F600;">
<!ENTITY unused "&#60;child/>">
<!ATTLIST root fallback CDATA "&greeting;">
"
string(11) "héllo 😀"
string(11) "héllo 😀"
string(11) "héllo 😀"
string(11) "héllo 😀"
<?xml version="1.0"?>
<!DOCTYPE root [
<!ENTITY greeting "h&#233;llo &#x1F600;">
<!ENTITY unused "&#60;child/>">
<!ATTLIST root fallback CDATA "&greeting;">
]>
<root explicit="&greeting;" fallback="&greeting;">&greeting;</root>

string(118) "<!ENTITY greeting "h&#233;llo &#x1F600;">
<!ENTITY unused "&#60;child/>">
<!ATTLIST root fallback CDATA "&greeting;">
"
string(11) "héllo 😀"
string(11) "héllo 😀"
string(11) "héllo 😀"
string(11) "héllo 😀"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root [
<!ENTITY greeting "h&#233;llo &#x1F600;">
<!ENTITY unused "&#60;child/>">
<!ATTLIST root fallback CDATA "&greeting;">
]>
<root explicit="&greeting;" fallback="&greeting;">&greeting;</root>
<?xml version="1.0"?>
<!DOCTYPE root [
<!ENTITY greeting "h&#233;llo &#x1F600;">
<!ENTITY unused "&#60;child/>">
<!ATTLIST root fallback CDATA "&greeting;">
]>
<root explicit="&greeting;" fallback="&greeting;">&greeting;</root>
"#;
    let expected = if super::libxml_2_15() {
        expected
            .replace(r#"string(118) "<!ENTITY"#, r#"string(122) "<!ENTITY"#)
            .replace(r#"CDATA "&greeting;""#, r#"CDATA "&amp;greeting;""#)
    } else {
        expected.to_owned()
    };
    super::assert_php(
        r#"<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY greeting 'h&#233;llo &#x1F600;'>
<!ENTITY unused '&#60;child/>'>
<!ATTLIST root fallback CDATA '&greeting;'>
]>
<root explicit="&greeting;">&greeting;</root>
XML;

foreach ([0, LIBXML_DTDATTR] as $flags) {
    $legacy = new DOMDocument;
    $legacy->loadXML($xml, $flags);
    $modern = Dom\XMLDocument::createFromString($xml, $flags);
    foreach ([$legacy, $modern] as $document) {
        $root = $document->documentElement;
        var_dump($document->doctype->internalSubset, $root->textContent,
            $root->firstChild->firstChild->firstChild->nodeValue,
            $root->getAttribute('explicit'), $root->getAttribute('fallback'));
        echo $document->saveXML(), "\n";
    }
    echo simplexml_load_string($xml, options: $flags)->asXML();
}
"#,
        expected.as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_entity_namespace_notices() {
    // Namespace errors on 2.15 are emitted even with LIBXML_NOWARNING.
    // Internal errors are collected once for each document API.
    let (reported, internal) = if super::libxml_2_15() {
        (r#"
Warning: DOMDocument::loadXML(): Namespace prefix p for attr on item is not defined in Entity, line: 1 in /case.php on line 17

Warning: DOMDocument::loadXML(): Namespace prefix p on item is not defined in Entity, line: 1 in /case.php on line 17

Warning: DOMDocument::loadXML(): Namespace prefix p on inner is not defined in Entity, line: 1 in /case.php on line 17

Warning: DOMDocument::loadXML(): Namespace prefix p on ñ is not defined in Entity, line: 3 in /case.php on line 17
string(6) "p:item"
NULL
string(0) ""
<p:item p:attr="value">
	<child>&inner;</child>
<p:ñ/></p:item>
array(6) {
  ["level"]=>
  int(2)
  ["code"]=>
  int(201)
  ["column"]=>
  int(53)
  ["message"]=>
  string(40) "Namespace prefix p on ñ is not defined
"
  ["file"]=>
  string(0) ""
  ["line"]=>
  int(7)
}

Warning: Dom\XMLDocument::createFromString(): Namespace prefix p for attr on item is not defined in Entity, line: 1 in /case.php on line 20

Warning: Dom\XMLDocument::createFromString(): Namespace prefix p on item is not defined in Entity, line: 1 in /case.php on line 20

Warning: Dom\XMLDocument::createFromString(): Namespace prefix p on inner is not defined in Entity, line: 1 in /case.php on line 20

Warning: Dom\XMLDocument::createFromString(): Namespace prefix p on ñ is not defined in Entity, line: 3 in /case.php on line 20
string(6) "p:item"
NULL
NULL
<p:item p:attr="value">
	<child>&inner;</child>
<p:ñ/></p:item>
array(6) {
  ["level"]=>
  int(2)
  ["code"]=>
  int(201)
  ["column"]=>
  int(53)
  ["message"]=>
  string(40) "Namespace prefix p on ñ is not defined
"
  ["file"]=>
  string(0) ""
  ["line"]=>
  int(7)
}

Warning: simplexml_load_string(): namespace error : Namespace prefix p for attr on item is not defined in /case.php on line 32

Warning: simplexml_load_string(): <root xmlns="urn:root" xmlns:p="urn:outside">&outer;&outer;</root> in /case.php on line 32

Warning: simplexml_load_string():                                                     ^ in /case.php on line 32

Warning: simplexml_load_string(): <p:item p:attr="value"> in /case.php on line 32

Warning: simplexml_load_string():                       ^ in /case.php on line 32

Warning: simplexml_load_string(): namespace error : Namespace prefix p on item is not defined in /case.php on line 32

Warning: simplexml_load_string(): <root xmlns="urn:root" xmlns:p="urn:outside">&outer;&outer;</root> in /case.php on line 32

Warning: simplexml_load_string():                                                     ^ in /case.php on line 32

Warning: simplexml_load_string(): <p:item p:attr="value"> in /case.php on line 32

Warning: simplexml_load_string():                       ^ in /case.php on line 32

Warning: simplexml_load_string(): namespace error : Namespace prefix p on inner is not defined in /case.php on line 32

Warning: simplexml_load_string(): 	<child>&inner;</child> in /case.php on line 32

Warning: simplexml_load_string(): 	              ^ in /case.php on line 32

Warning: simplexml_load_string(): <p:inner/> in /case.php on line 32

Warning: simplexml_load_string():         ^ in /case.php on line 32

Warning: simplexml_load_string(): namespace error : Namespace prefix p on ñ is not defined in /case.php on line 32

Warning: simplexml_load_string(): <root xmlns="urn:root" xmlns:p="urn:outside">&outer;&outer;</root> in /case.php on line 32

Warning: simplexml_load_string():                                                     ^ in /case.php on line 32

Warning: simplexml_load_string(): <p:ñ/></p:item> in /case.php on line 32

Warning: simplexml_load_string():      ^ in /case.php on line 32
string(4) "root"
"#.repeat(2), r#"array(6) {
  ["level"]=>
  int(2)
  ["code"]=>
  int(201)
  ["column"]=>
  int(53)
  ["message"]=>
  string(51) "Namespace prefix p for attr on item is not defined
"
  ["file"]=>
  string(0) ""
  ["line"]=>
  int(7)
}
array(6) {
  ["level"]=>
  int(2)
  ["code"]=>
  int(201)
  ["column"]=>
  int(53)
  ["message"]=>
  string(42) "Namespace prefix p on item is not defined
"
  ["file"]=>
  string(0) ""
  ["line"]=>
  int(7)
}
array(6) {
  ["level"]=>
  int(2)
  ["code"]=>
  int(201)
  ["column"]=>
  int(16)
  ["message"]=>
  string(43) "Namespace prefix p on inner is not defined
"
  ["file"]=>
  string(0) ""
  ["line"]=>
  int(2)
}
array(6) {
  ["level"]=>
  int(2)
  ["code"]=>
  int(201)
  ["column"]=>
  int(53)
  ["message"]=>
  string(40) "Namespace prefix p on ñ is not defined
"
  ["file"]=>
  string(0) ""
  ["line"]=>
  int(7)
}
"#)
    } else {
        (r#"
Notice: DOMDocument::loadXML(): Namespace prefix p was not found in Entity, line: 1 in /case.php on line 17

Notice: DOMDocument::loadXML(): Namespace default prefix was not found in Entity, line: 2 in /case.php on line 17

Notice: DOMDocument::loadXML(): Namespace prefix p was not found in Entity, line: 1 in /case.php on line 17

Notice: DOMDocument::loadXML(): Namespace prefix p was not found in Entity, line: 3 in /case.php on line 17
string(4) "item"
NULL
string(5) "value"
<item attr="value">
	<child>&inner;</child>
<ñ/></item>
array(6) {
  ["level"]=>
  int(1)
  ["code"]=>
  int(201)
  ["column"]=>
  int(5)
  ["message"]=>
  string(33) "Namespace prefix p was not found
"
  ["file"]=>
  string(0) ""
  ["line"]=>
  int(3)
}

Notice: Dom\XMLDocument::createFromString(): Namespace prefix p was not found in Entity, line: 1 in /case.php on line 20

Notice: Dom\XMLDocument::createFromString(): Namespace default prefix was not found in Entity, line: 2 in /case.php on line 20

Notice: Dom\XMLDocument::createFromString(): Namespace prefix p was not found in Entity, line: 1 in /case.php on line 20

Notice: Dom\XMLDocument::createFromString(): Namespace prefix p was not found in Entity, line: 3 in /case.php on line 20
string(4) "item"
NULL
string(5) "value"
<item attr="value">
	<child>&inner;</child>
<ñ/></item>
array(6) {
  ["level"]=>
  int(1)
  ["code"]=>
  int(201)
  ["column"]=>
  int(5)
  ["message"]=>
  string(33) "Namespace prefix p was not found
"
  ["file"]=>
  string(0) ""
  ["line"]=>
  int(3)
}

Warning: simplexml_load_string(): namespace warning : Namespace prefix p was not found in /case.php on line 32

Warning: simplexml_load_string(): <p:item p:attr="value"> in /case.php on line 32

Warning: simplexml_load_string():                       ^ in /case.php on line 32

Warning: simplexml_load_string(): namespace warning : Namespace default prefix was not found in /case.php on line 32

Warning: simplexml_load_string(): 	<child>&inner;</child> in /case.php on line 32

Warning: simplexml_load_string(): 	      ^ in /case.php on line 32

Warning: simplexml_load_string(): namespace warning : Namespace prefix p was not found in /case.php on line 32

Warning: simplexml_load_string(): <p:inner/> in /case.php on line 32

Warning: simplexml_load_string():         ^ in /case.php on line 32

Warning: simplexml_load_string(): namespace warning : Namespace prefix p was not found in /case.php on line 32

Warning: simplexml_load_string(): <p:ñ/></p:item> in /case.php on line 32

Warning: simplexml_load_string():      ^ in /case.php on line 32
string(4) "root"
string(4) "item"
NULL
string(5) "value"
<item attr="value">
	<child>&inner;</child>
<ñ/></item>
array(6) {
  ["level"]=>
  int(1)
  ["code"]=>
  int(201)
  ["column"]=>
  int(5)
  ["message"]=>
  string(33) "Namespace prefix p was not found
"
  ["file"]=>
  string(0) ""
  ["line"]=>
  int(3)
}
string(4) "item"
NULL
string(5) "value"
<item attr="value">
	<child>&inner;</child>
<ñ/></item>
array(6) {
  ["level"]=>
  int(1)
  ["code"]=>
  int(201)
  ["column"]=>
  int(5)
  ["message"]=>
  string(33) "Namespace prefix p was not found
"
  ["file"]=>
  string(0) ""
  ["line"]=>
  int(3)
}
string(4) "root"
"#.to_owned(), r#"array(6) {
  ["level"]=>
  int(1)
  ["code"]=>
  int(201)
  ["column"]=>
  int(23)
  ["message"]=>
  string(33) "Namespace prefix p was not found
"
  ["file"]=>
  string(0) ""
  ["line"]=>
  int(1)
}
array(6) {
  ["level"]=>
  int(1)
  ["code"]=>
  int(201)
  ["column"]=>
  int(8)
  ["message"]=>
  string(39) "Namespace default prefix was not found
"
  ["file"]=>
  string(0) ""
  ["line"]=>
  int(2)
}
array(6) {
  ["level"]=>
  int(1)
  ["code"]=>
  int(201)
  ["column"]=>
  int(9)
  ["message"]=>
  string(33) "Namespace prefix p was not found
"
  ["file"]=>
  string(0) ""
  ["line"]=>
  int(1)
}
array(6) {
  ["level"]=>
  int(1)
  ["code"]=>
  int(201)
  ["column"]=>
  int(5)
  ["message"]=>
  string(33) "Namespace prefix p was not found
"
  ["file"]=>
  string(0) ""
  ["line"]=>
  int(3)
}
"#)
    };
    super::assert_php(
        r#"<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY inner '<p:inner/>'>
<!ENTITY outer '<p:item p:attr="value">
	<child>&inner;</child>
<p:ñ/></p:item>'>
]>
<root xmlns="urn:root" xmlns:p="urn:outside">&outer;&outer;</root>
XML;

$parse = [
    static function (int $flags) use ($xml) {
        $document = new DOMDocument;
        $document->loadXML($xml, $flags);
        return $document;
    },
    static fn (int $flags) => Dom\XMLDocument::createFromString($xml, $flags),
];

foreach ([0, LIBXML_NOWARNING] as $flags) {
    foreach ($parse as $load) {
        libxml_clear_errors();
        $document = $load($flags);
        $item = $document->documentElement->firstChild->firstChild->firstChild;
        var_dump($item->nodeName, $item->namespaceURI, $item->getAttribute('attr'));
        echo $document->saveXML($item), "\n";
        var_dump(get_object_vars(libxml_get_last_error()));
    }
    var_dump(simplexml_load_string($xml, null, $flags)->getName());
}

libxml_use_internal_errors(true);
foreach ($parse as $load) {
    libxml_clear_errors();
    $load(LIBXML_NOWARNING);
    foreach (libxml_get_errors() as $error) {
        var_dump(get_object_vars($error));
    }
}
libxml_use_internal_errors(false);
"#,
        [reported.as_str(), internal, internal].concat().as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_entity_references() {
    let undefined_entity = if super::libxml_2_15() {
        r#""#
    } else {
        r#"int(26)
"#
    };
    super::assert_php(
        r#"<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY greeting 'héllo'>
<!ENTITY empty ''>
]>
<root>first
&greeting;
second&greeting;&empty;<child>&greeting;</child></root>
XML;

$legacy = new DOMDocument;
$legacy->loadXML($xml);
$modern = Dom\XMLDocument::createFromString($xml);
foreach ([$legacy, $modern] as $document) {
    $root = $document->documentElement;
    var_dump($root->textContent, $root->childNodes->length);
    foreach ($root->childNodes as $node) {
        var_dump($node->nodeType, $node->nodeName, $node->getLineNo(), $node->textContent);
        if ($node->nodeType === XML_ENTITY_REF_NODE) {
            $entity = $node->firstChild;
            var_dump($entity?->nodeName, $entity?->firstChild?->nodeValue);
        }
    }
    echo $document->saveXML(), "\n";
}
$simple = simplexml_load_string($xml);
var_dump((string) $simple, (string) $simple->child);
echo $simple->asXML();

libxml_use_internal_errors(true);
var_dump($legacy->loadXML("<!DOCTYPE root [<!ENTITY invalid 'a]]>b'>]><root>&invalid;</root>"));
foreach (libxml_get_errors() as $error) {
    var_dump($error->code);
}
libxml_clear_errors();
"#,
        [
            r##"string(31) "first
héllo
secondhéllohéllo"
int(6)
int(3)
string(5) "#text"
int(6)
string(6) "first
"
int(5)
string(8) "greeting"
int(6)
string(6) "héllo"
string(8) "greeting"
string(6) "héllo"
int(3)
string(5) "#text"
int(7)
string(7) "
second"
int(5)
string(8) "greeting"
int(7)
string(6) "héllo"
string(8) "greeting"
string(6) "héllo"
int(5)
string(5) "empty"
int(5)
string(0) ""
string(5) "empty"
NULL
int(1)
string(5) "child"
int(7)
string(6) "héllo"
<?xml version="1.0"?>
<!DOCTYPE root [
<!ENTITY greeting "héllo">
<!ENTITY empty "">
]>
<root>first
&greeting;
second&greeting;&empty;<child>&greeting;</child></root>

string(31) "first
héllo
secondhéllohéllo"
int(6)
int(3)
string(5) "#text"
int(6)
string(6) "first
"
int(5)
string(8) "greeting"
int(6)
NULL
string(8) "greeting"
string(6) "héllo"
int(3)
string(5) "#text"
int(7)
string(7) "
second"
int(5)
string(8) "greeting"
int(7)
NULL
string(8) "greeting"
string(6) "héllo"
int(5)
string(5) "empty"
int(5)
NULL
string(5) "empty"
NULL
int(1)
string(5) "child"
int(7)
string(6) "héllo"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root [
<!ENTITY greeting "héllo">
<!ENTITY empty "">
]>
<root>first
&greeting;
second&greeting;&empty;<child>&greeting;</child></root>
string(25) "first
héllo
secondhéllo"
string(6) "héllo"
<?xml version="1.0"?>
<!DOCTYPE root [
<!ENTITY greeting "héllo">
<!ENTITY empty "">
]>
<root>first
&greeting;
second&greeting;&empty;<child>&greeting;</child></root>
bool(false)
int(62)
"##,
            undefined_entity,
        ]
        .concat()
        .as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_enumeration_attlist() {
    let errors = if super::libxml_2_15() {
        r#"bool(false)
int(68)
int(118)
bool(false)
int(65)
int(118)
"#
    } else {
        r#"int(541)
bool(false)
int(68)
int(1)
int(61)
int(4)
bool(false)
int(65)
int(1)
int(61)
int(4)
"#
    };
    super::assert_php(
        r#"<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!NOTATION gif SYSTEM "image/gif">
<!ATTLIST root color ( red|green
                     |blue ) #REQUIRED p:format NOTATION ( gif ) #IMPLIED
                     version (1 | 2) #IMPLIED>
]>
<root xmlns:p="urn:test" color="  green  " p:format=" gif " version=" 2 "/>
XML;

$legacy = new DOMDocument;
$legacy->loadXML($xml);
$modern = Dom\XMLDocument::createFromString($xml);
foreach ([$legacy, $modern] as $document) {
    $root = $document->documentElement;
    var_dump($document->doctype->internalSubset,
        $root->getAttribute('color'), $root->getAttributeNS('urn:test', 'format'),
        $root->getAttribute('version'), $root->getLineNo());
    echo $document->saveXML(), "\n";
}
echo simplexml_load_string($xml)->asXML();

libxml_use_internal_errors(true);
foreach (['a (red|red) #IMPLIED', 'a NOTATION (1) #IMPLIED',
          'a (red) #IMPLIEDb CDATA #IMPLIED'] as $declaration) {
    var_dump($legacy->loadXML("<!DOCTYPE root [<!ATTLIST root $declaration>]><root/>"));
    foreach (libxml_get_errors() as $error) {
        var_dump($error->code);
    }
    libxml_clear_errors();
}
"#,
        [
            r#"string(143) "<!ATTLIST root color (red | green | blue) #REQUIRED>
<!ATTLIST root p:format NOTATION (gif) #IMPLIED>
<!ATTLIST root version (1 | 2) #IMPLIED>
"
string(5) "green"
string(3) "gif"
string(1) "2"
int(7)
<?xml version="1.0"?>
<!DOCTYPE root [
<!NOTATION gif SYSTEM "image/gif" >
<!ATTLIST root color (red | green | blue) #REQUIRED>
<!ATTLIST root p:format NOTATION (gif) #IMPLIED>
<!ATTLIST root version (1 | 2) #IMPLIED>
]>
<root xmlns:p="urn:test" color="green" p:format="gif" version="2"/>

string(143) "<!ATTLIST root color (red | green | blue) #REQUIRED>
<!ATTLIST root p:format NOTATION (gif) #IMPLIED>
<!ATTLIST root version (1 | 2) #IMPLIED>
"
string(5) "green"
string(3) "gif"
string(1) "2"
int(7)
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root [
<!NOTATION gif SYSTEM "image/gif" >
<!ATTLIST root color (red | green | blue) #REQUIRED>
<!ATTLIST root p:format NOTATION (gif) #IMPLIED>
<!ATTLIST root version (1 | 2) #IMPLIED>
]>
<root xmlns:p="urn:test" color="green" p:format="gif" version="2"/>
<?xml version="1.0"?>
<!DOCTYPE root [
<!NOTATION gif SYSTEM "image/gif" >
<!ATTLIST root color (red | green | blue) #REQUIRED>
<!ATTLIST root p:format NOTATION (gif) #IMPLIED>
<!ATTLIST root version (1 | 2) #IMPLIED>
]>
<root xmlns:p="urn:test" color="green" p:format="gif" version="2"/>
bool(true)
"#,
            errors,
        ]
        .concat()
        .as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_markup_entities() {
    let expected = r##"string(38) "hellocommentdatarawhellocommentdataraw"
bool(true)
bool(true)
string(4) "item"
int(0)
bool(true)
<item id="id"><p:label xmlns:p="urn:label" p:name="label">&greeting;</p:label></item>
string(8) "#comment"
int(0)
bool(true)
<!--comment-->
string(2) "pi"
int(0)
bool(true)
<?pi data?>
string(14) "#cdata-section"
int(0)
bool(true)
<![CDATA[raw]]>
string(9) "urn:label"
string(5) "label"
<?xml version="1.0"?>
<!DOCTYPE root [
<!ENTITY greeting "hello">
<!ENTITY message '<item id="id"><p:label xmlns:p="urn:label" p:name="label">&greeting;</p:label></item><!--comment--><?pi data?><![CDATA[raw]]>'>
<!ATTLIST item id ID #IMPLIED>
]>
<root xmlns:p="urn:outer">&message;&message;</root>

string(38) "hellocommentdatarawhellocommentdataraw"
bool(true)
bool(true)
string(4) "item"
int(0)
bool(true)
<item id="id"><p:label xmlns:p="urn:label" p:name="label">&greeting;</p:label></item>
string(8) "#comment"
int(0)
bool(true)
<!--comment-->
string(2) "pi"
int(0)
bool(true)
<?pi data?>
string(14) "#cdata-section"
int(0)
bool(true)
<![CDATA[raw]]>
string(9) "urn:label"
string(5) "label"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root [
<!ENTITY greeting "hello">
<!ENTITY message '<item id="id"><p:label xmlns:p="urn:label" p:name="label">&greeting;</p:label></item><!--comment--><?pi data?><![CDATA[raw]]>'>
<!ATTLIST item id ID #IMPLIED>
]>
<root xmlns:p="urn:outer">&message;&message;</root>
string(6) "rawraw"
<?xml version="1.0"?>
<!DOCTYPE root [
<!ENTITY greeting "hello">
<!ENTITY message '<item id="id"><p:label xmlns:p="urn:label" p:name="label">&greeting;</p:label></item><!--comment--><?pi data?><![CDATA[raw]]>'>
<!ATTLIST item id ID #IMPLIED>
]>
<root xmlns:p="urn:outer">&message;&message;</root>
bool(true)
<wrapper>&nested;<item label="override"/></wrapper>
<item id="id" explicit="explicit"/>
bool(true)
<wrapper>&nested;<item label="override"/></wrapper>
<item id="id" explicit="explicit"/>
bool(true)
<wrapper>&nested;<item label="override"/></wrapper>
<item id="id" explicit="explicit" label="default"/>
bool(true)
<wrapper>&nested;<item label="override"/></wrapper>
<item id="id" explicit="explicit" label="default"/>
bool(true)
bool(true)
string(9) "urn:inner"
NULL
<item/>
<wrapper xmlns="urn:inner">&item;</wrapper>
bool(true)
bool(true)
string(9) "urn:inner"
NULL
<item/>
<wrapper xmlns="urn:inner">&item;</wrapper>
"##;
    let expected = if super::libxml_2_15() {
        expected
            .replace(
                r#"string(38) "hellocommentdatarawhellocommentdataraw""#,
                r#"string(16) "hellorawhelloraw""#,
            )
            .replace(r#"string(6) "rawraw""#, r#"string(16) "hellorawhelloraw""#)
            .replace(
                r#"bool(true)
string(4) "item""#,
                r#"bool(false)
string(4) "item""#,
            )
            .replace(
                r#"int(0)
bool(true)"#,
                r#"int(1)
bool(true)"#,
            )
            .replace(
                r#"bool(true)
<wrapper>"#,
                r#"bool(false)
<wrapper>"#,
            )
    } else {
        expected.to_owned()
    };
    super::assert_php(
        r#"<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY greeting "hello">
<!ENTITY message '<item id="id"><p:label xmlns:p="urn:label" p:name="label">&greeting;</p:label></item><!--comment--><?pi data?><![CDATA[raw]]>'>
<!ATTLIST item id ID #IMPLIED>
]>
<root xmlns:p="urn:outer">&message;&message;</root>
XML;

$legacy = new DOMDocument;
$legacy->loadXML($xml);
$modern = Dom\XMLDocument::createFromString($xml);
foreach ([$legacy, $modern] as $document) {
    $root = $document->documentElement;
    $entity = $root->firstChild->firstChild;
    var_dump($root->textContent, $entity === $root->lastChild->firstChild);
    var_dump($document->getElementById('id') === $entity->firstChild);
    foreach ($entity->childNodes as $child) {
        var_dump($child->nodeName, $child->getLineNo(), $child->parentNode === $entity);
        echo $document->saveXML($child), "\n";
    }
    $label = $entity->firstChild->firstChild;
    var_dump($label->namespaceURI, $label->getAttributeNS('urn:label', 'name'));
    echo $document->saveXML(), "\n";
}
$simple = simplexml_load_string($xml);
var_dump((string) $simple);
echo $simple->asXML();

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY nested '<item id="id" explicit="explicit"/>'>
<!ENTITY message '<wrapper>&nested;<item label="override"/></wrapper>'>
<!ATTLIST item id ID #IMPLIED label CDATA "default">
]>
<root>&message;&message;</root>
XML;

foreach ([0, LIBXML_DTDATTR] as $flags) {
    $legacy = new DOMDocument;
    $legacy->loadXML($xml, $flags);
    $modern = Dom\XMLDocument::createFromString($xml, $flags);
    foreach ([$legacy, $modern] as $document) {
        $wrapper = $document->documentElement->firstChild->firstChild->firstChild;
        $item = $wrapper->firstChild->firstChild->firstChild;
        var_dump($document->getElementById('id') === $item);
        echo $document->saveXML($wrapper), "\n";
        echo $document->saveXML($item), "\n";
    }
}

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY item '<item/>'>
<!ENTITY wrapper '<wrapper xmlns="urn:inner">&item;</wrapper>'>
]>
<root>&item;<left xmlns="urn:left">&item;</left><right xmlns="urn:right">&wrapper;</right></root>
XML;

$legacy = new DOMDocument;
$legacy->loadXML($xml);
$modern = Dom\XMLDocument::createFromString($xml);
foreach ([$legacy, $modern] as $document) {
    $root = $document->documentElement;
    $declaration = $root->firstChild->firstChild;
    $leftRef = $root->firstElementChild->firstChild;
    $wrapper = $root->lastElementChild->firstChild->firstChild->firstChild;
    var_dump($declaration === $leftRef->firstChild);
    var_dump($declaration === $wrapper->firstChild->firstChild);
    var_dump($wrapper->namespaceURI, $declaration->firstChild->namespaceURI);
    echo $document->saveXML($declaration->firstChild), "\n";
    echo $document->saveXML($wrapper), "\n";
}
"#,
        expected.as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_namespace_default_references() {
    let expected = r#"string(238) "<!ENTITY uri "urn:entity">
<!ATTLIST root xmlns CDATA "urn:root">
<!ATTLIST root xmlns:p CDATA #FIXED "urn:a&#38;b">
<!ATTLIST root xmlns:q CDATA "&uri;">
<!ATTLIST root xmlns:t CDATA "urn:x	y">
<!ATTLIST child xmlns:p CDATA "urn:child">
"
string(8) "urn:root"
string(11) "urn:a&#38;b"
NULL
int(9)
string(5) "&uri;"
NULL
int(9)
string(7) "urn:x	y"
NULL
int(9)
string(8) "urn:root"
string(9) "urn:child"
int(9)
<?xml version="1.0"?>
<!DOCTYPE root [
<!ENTITY uri "urn:entity">
<!ATTLIST root xmlns CDATA "urn:root">
<!ATTLIST root xmlns:p CDATA #FIXED "urn:a&#38;b">
<!ATTLIST root xmlns:q CDATA "&uri;">
<!ATTLIST root xmlns:t CDATA "urn:x	y">
<!ATTLIST child xmlns:p CDATA "urn:child">
]>
<root xmlns="urn:root" xmlns:p="urn:a&#38;b" xmlns:q="&uri;" xmlns:t="urn:x	y"><p:item/><q:item/><t:item/><child xmlns:p="urn:child"><p:item/></child></root>

string(238) "<!ENTITY uri "urn:entity">
<!ATTLIST root xmlns CDATA "urn:root">
<!ATTLIST root xmlns:p CDATA #FIXED "urn:a&#38;b">
<!ATTLIST root xmlns:q CDATA "&uri;">
<!ATTLIST root xmlns:t CDATA "urn:x	y">
<!ATTLIST child xmlns:p CDATA "urn:child">
"
string(8) "urn:root"
string(11) "urn:a&#38;b"
NULL
int(9)
string(5) "&uri;"
NULL
int(9)
string(7) "urn:x	y"
NULL
int(9)
string(8) "urn:root"
string(9) "urn:child"
int(9)
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root [
<!ENTITY uri "urn:entity">
<!ATTLIST root xmlns CDATA "urn:root">
<!ATTLIST root xmlns:p CDATA #FIXED "urn:a&#38;b">
<!ATTLIST root xmlns:q CDATA "&uri;">
<!ATTLIST root xmlns:t CDATA "urn:x	y">
<!ATTLIST child xmlns:p CDATA "urn:child">
]>
<root xmlns="urn:root" xmlns:p="urn:a&amp;#38;b" xmlns:q="&amp;uri;" xmlns:t="urn:x&#9;y"><p:item/><q:item/><t:item/><child xmlns:p="urn:child"><p:item/></child></root>
<?xml version="1.0"?>
<!DOCTYPE root [
<!ENTITY uri "urn:entity">
<!ATTLIST root xmlns CDATA "urn:root">
<!ATTLIST root xmlns:p CDATA #FIXED "urn:a&#38;b">
<!ATTLIST root xmlns:q CDATA "&uri;">
<!ATTLIST root xmlns:t CDATA "urn:x	y">
<!ATTLIST child xmlns:p CDATA "urn:child">
]>
<root xmlns="urn:root" xmlns:p="urn:a&#38;b" xmlns:q="&uri;" xmlns:t="urn:x	y"><p:item/><q:item/><t:item/><child xmlns:p="urn:child"><p:item/></child></root>
string(238) "<!ENTITY uri "urn:entity">
<!ATTLIST root xmlns CDATA "urn:root">
<!ATTLIST root xmlns:p CDATA #FIXED "urn:a&#38;b">
<!ATTLIST root xmlns:q CDATA "&uri;">
<!ATTLIST root xmlns:t CDATA "urn:x	y">
<!ATTLIST child xmlns:p CDATA "urn:child">
"
string(8) "urn:root"
string(11) "urn:a&#38;b"
NULL
int(9)
string(5) "&uri;"
NULL
int(9)
string(7) "urn:x	y"
NULL
int(9)
string(8) "urn:root"
string(9) "urn:child"
int(9)
<?xml version="1.0"?>
<!DOCTYPE root [
<!ENTITY uri "urn:entity">
<!ATTLIST root xmlns CDATA "urn:root">
<!ATTLIST root xmlns:p CDATA #FIXED "urn:a&#38;b">
<!ATTLIST root xmlns:q CDATA "&uri;">
<!ATTLIST root xmlns:t CDATA "urn:x	y">
<!ATTLIST child xmlns:p CDATA "urn:child">
]>
<root xmlns="urn:root" xmlns:p="urn:a&#38;b" xmlns:q="&uri;" xmlns:t="urn:x	y"><p:item/><q:item/><t:item/><child xmlns:p="urn:child"><p:item/></child></root>

string(238) "<!ENTITY uri "urn:entity">
<!ATTLIST root xmlns CDATA "urn:root">
<!ATTLIST root xmlns:p CDATA #FIXED "urn:a&#38;b">
<!ATTLIST root xmlns:q CDATA "&uri;">
<!ATTLIST root xmlns:t CDATA "urn:x	y">
<!ATTLIST child xmlns:p CDATA "urn:child">
"
string(8) "urn:root"
string(11) "urn:a&#38;b"
NULL
int(9)
string(5) "&uri;"
NULL
int(9)
string(7) "urn:x	y"
NULL
int(9)
string(8) "urn:root"
string(9) "urn:child"
int(9)
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root [
<!ENTITY uri "urn:entity">
<!ATTLIST root xmlns CDATA "urn:root">
<!ATTLIST root xmlns:p CDATA #FIXED "urn:a&#38;b">
<!ATTLIST root xmlns:q CDATA "&uri;">
<!ATTLIST root xmlns:t CDATA "urn:x	y">
<!ATTLIST child xmlns:p CDATA "urn:child">
]>
<root xmlns="urn:root" xmlns:p="urn:a&amp;#38;b" xmlns:q="&amp;uri;" xmlns:t="urn:x&#9;y"><p:item/><q:item/><t:item/><child xmlns:p="urn:child"><p:item/></child></root>
<?xml version="1.0"?>
<!DOCTYPE root [
<!ENTITY uri "urn:entity">
<!ATTLIST root xmlns CDATA "urn:root">
<!ATTLIST root xmlns:p CDATA #FIXED "urn:a&#38;b">
<!ATTLIST root xmlns:q CDATA "&uri;">
<!ATTLIST root xmlns:t CDATA "urn:x	y">
<!ATTLIST child xmlns:p CDATA "urn:child">
]>
<root xmlns="urn:root" xmlns:p="urn:a&#38;b" xmlns:q="&uri;" xmlns:t="urn:x	y"><p:item/><q:item/><t:item/><child xmlns:p="urn:child"><p:item/></child></root>
"#;
    let expected = if super::libxml_2_15() {
        expected
            .replace(r#"string(238) "<!ENTITY"#, r#"string(249) "<!ENTITY"#)
            .replace(
                r#"CDATA #FIXED "urn:a&#38;b""#,
                r#"CDATA #FIXED "urn:a&amp;#38;b""#,
            )
            .replace(r#"CDATA "&uri;""#, r#"CDATA "&amp;uri;""#)
            .replace(r#"CDATA "urn:x	y""#, r#"CDATA "urn:x&#9;y""#)
            .replace(
                r#"xmlns:p="urn:a&#38;b" xmlns:q="&uri;" xmlns:t="urn:x	y""#,
                r#"xmlns:p="urn:a&amp;#38;b" xmlns:q="&amp;uri;" xmlns:t="urn:x&#9;y""#,
            )
    } else {
        expected.to_owned()
    };
    super::assert_php(
        r#"<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY uri "urn:entity">
<!ATTLIST root xmlns CDATA "urn:&#x72;oot"
               xmlns:p CDATA #FIXED "urn:a&amp;b"
               xmlns:q CDATA "&uri;"
               xmlns:t CDATA "urn:x&#9;y">
<!ATTLIST child xmlns:p CDATA "urn:&#99;hild">
]>
<root><p:item/><q:item/><t:item/><child><p:item/></child></root>
XML;

foreach ([0, LIBXML_DTDATTR] as $flags) {
    $legacy = new DOMDocument;
    $legacy->loadXML($xml, $flags);
    $modern = Dom\XMLDocument::createFromString($xml, $flags);
    foreach ([$legacy, $modern] as $document) {
        var_dump($document->doctype->internalSubset, $document->documentElement->namespaceURI);
        foreach ($document->documentElement->childNodes as $child) {
            var_dump($child->namespaceURI, $child->firstChild?->namespaceURI, $child->getLineNo());
        }
        echo $document->saveXML(), "\n";
    }
    echo simplexml_load_string($xml, options: $flags)->asXML();
}
"#,
        expected.as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_namespace_defaults() {
    super::assert_php(
        r#"<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE r [
<!ATTLIST r xmlns CDATA "urn:root" xmlns:p CDATA "urn:p" xmlns:q CDATA #FIXED "urn:q" p:tag CDATA "default">
<!ATTLIST child xmlns CDATA "" xmlns:p CDATA "urn:child">
]>
<r xmlns:x="urn:x" explicit="one" xmlns:q="urn:explicit"><p:item/><child><p:item/></child></r>
XML;
foreach ([0, LIBXML_DTDATTR] as $flags) {
    $legacy = new DOMDocument;
    $legacy->loadXML($xml, $flags);
    $modern = Dom\XMLDocument::createFromString($xml, $flags);
    foreach ([$legacy, $modern] as $doc) {
        $r = $doc->documentElement;
        var_dump($r->namespaceURI, $r->firstChild->namespaceURI, $r->lastChild->namespaceURI, $r->lastChild->firstChild->namespaceURI);
        echo $doc->saveXML(), "\n";
    }
    echo simplexml_load_string($xml, options: $flags)->asXML();
}
"#,
        r#"string(8) "urn:root"
string(5) "urn:p"
NULL
string(9) "urn:child"
<?xml version="1.0"?>
<!DOCTYPE r [
<!ATTLIST r xmlns CDATA "urn:root">
<!ATTLIST r xmlns:p CDATA "urn:p">
<!ATTLIST r xmlns:q CDATA #FIXED "urn:q">
<!ATTLIST r p:tag CDATA "default">
<!ATTLIST child xmlns CDATA "">
<!ATTLIST child xmlns:p CDATA "urn:child">
]>
<r xmlns:x="urn:x" xmlns:q="urn:explicit" xmlns="urn:root" xmlns:p="urn:p" explicit="one"><p:item/><child xmlns="" xmlns:p="urn:child"><p:item/></child></r>

string(8) "urn:root"
string(5) "urn:p"
NULL
string(9) "urn:child"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE r [
<!ATTLIST r xmlns CDATA "urn:root">
<!ATTLIST r xmlns:p CDATA "urn:p">
<!ATTLIST r xmlns:q CDATA #FIXED "urn:q">
<!ATTLIST r p:tag CDATA "default">
<!ATTLIST child xmlns CDATA "">
<!ATTLIST child xmlns:p CDATA "urn:child">
]>
<r xmlns:x="urn:x" xmlns:q="urn:explicit" xmlns="urn:root" xmlns:p="urn:p" explicit="one"><p:item/><child xmlns="" xmlns:p="urn:child"><p:item/></child></r>
<?xml version="1.0"?>
<!DOCTYPE r [
<!ATTLIST r xmlns CDATA "urn:root">
<!ATTLIST r xmlns:p CDATA "urn:p">
<!ATTLIST r xmlns:q CDATA #FIXED "urn:q">
<!ATTLIST r p:tag CDATA "default">
<!ATTLIST child xmlns CDATA "">
<!ATTLIST child xmlns:p CDATA "urn:child">
]>
<r xmlns:x="urn:x" xmlns:q="urn:explicit" xmlns="urn:root" xmlns:p="urn:p" explicit="one"><p:item/><child xmlns="" xmlns:p="urn:child"><p:item/></child></r>
string(8) "urn:root"
string(5) "urn:p"
NULL
string(9) "urn:child"
<?xml version="1.0"?>
<!DOCTYPE r [
<!ATTLIST r xmlns CDATA "urn:root">
<!ATTLIST r xmlns:p CDATA "urn:p">
<!ATTLIST r xmlns:q CDATA #FIXED "urn:q">
<!ATTLIST r p:tag CDATA "default">
<!ATTLIST child xmlns CDATA "">
<!ATTLIST child xmlns:p CDATA "urn:child">
]>
<r xmlns:x="urn:x" xmlns:q="urn:explicit" xmlns="urn:root" xmlns:p="urn:p" explicit="one" p:tag="default"><p:item/><child xmlns="" xmlns:p="urn:child"><p:item/></child></r>

string(8) "urn:root"
string(5) "urn:p"
NULL
string(9) "urn:child"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE r [
<!ATTLIST r xmlns CDATA "urn:root">
<!ATTLIST r xmlns:p CDATA "urn:p">
<!ATTLIST r xmlns:q CDATA #FIXED "urn:q">
<!ATTLIST r p:tag CDATA "default">
<!ATTLIST child xmlns CDATA "">
<!ATTLIST child xmlns:p CDATA "urn:child">
]>
<r xmlns:x="urn:x" xmlns:q="urn:explicit" xmlns="urn:root" xmlns:p="urn:p" explicit="one" p:tag="default"><p:item/><child xmlns="" xmlns:p="urn:child"><p:item/></child></r>
<?xml version="1.0"?>
<!DOCTYPE r [
<!ATTLIST r xmlns CDATA "urn:root">
<!ATTLIST r xmlns:p CDATA "urn:p">
<!ATTLIST r xmlns:q CDATA #FIXED "urn:q">
<!ATTLIST r p:tag CDATA "default">
<!ATTLIST child xmlns CDATA "">
<!ATTLIST child xmlns:p CDATA "urn:child">
]>
<r xmlns:x="urn:x" xmlns:q="urn:explicit" xmlns="urn:root" xmlns:p="urn:p" explicit="one" p:tag="default"><p:item/><child xmlns="" xmlns:p="urn:child"><p:item/></child></r>
"#.as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_nested_entities() {
    let expected = r##"string(16) "a&[ A ]ba&[ A ]b"
string(8) "a&[ A ]b"
string(8) "a&[ A ]b"
bool(true)
int(3)
string(5) "#text"
string(2) "a&"
int(0)
string(5) "outer"
int(5)
string(6) "middle"
NULL
int(0)
string(5) "outer"
int(3)
string(5) "#text"
string(1) "b"
int(0)
string(5) "outer"
<?xml version="1.0"?>
<!DOCTYPE root [
<!ENTITY inner " A ">
<!ENTITY middle "[&inner;]">
<!ENTITY outer "a&amp;&middle;b">
<!ATTLIST root fallback CDATA "&outer;">
]>
<root attribute="&outer;" fallback="&outer;">&outer;<child>&outer;</child></root>

string(16) "a&[ A ]ba&[ A ]b"
string(8) "a&[ A ]b"
string(8) "a&[ A ]b"
bool(true)
int(3)
string(5) "#text"
string(2) "a&"
int(0)
string(5) "outer"
int(5)
string(6) "middle"
NULL
int(0)
string(5) "outer"
int(3)
string(5) "#text"
string(1) "b"
int(0)
string(5) "outer"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root [
<!ENTITY inner " A ">
<!ENTITY middle "[&inner;]">
<!ENTITY outer "a&amp;&middle;b">
<!ATTLIST root fallback CDATA "&outer;">
]>
<root attribute="&outer;" fallback="&outer;">&outer;<child>&outer;</child></root>
<?xml version="1.0"?>
<!DOCTYPE root [
<!ENTITY inner " A ">
<!ENTITY middle "[&inner;]">
<!ENTITY outer "a&amp;&middle;b">
<!ATTLIST root fallback CDATA "&outer;">
]>
<root attribute="&outer;" fallback="&outer;">&outer;<child>&outer;</child></root>
"##;
    let expected = if super::libxml_2_15() {
        expected.replace(r#"CDATA "&outer;""#, r#"CDATA "&amp;outer;""#)
    } else {
        expected.to_owned()
    };
    super::assert_php(
        r#"<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY inner ' A '>
<!ENTITY middle '[&inner;]'>
<!ENTITY outer 'a&amp;&middle;b'>
<!ATTLIST root fallback CDATA '&outer;'>
]>
<root attribute="&outer;">&outer;<child>&outer;</child></root>
XML;

$legacy = new DOMDocument;
$legacy->loadXML($xml, LIBXML_DTDATTR);
$modern = Dom\XMLDocument::createFromString($xml, LIBXML_DTDATTR);
foreach ([$legacy, $modern] as $document) {
    $root = $document->documentElement;
    $declaration = $root->firstChild->firstChild;
    var_dump($root->textContent, $root->getAttribute('attribute'), $root->getAttribute('fallback'),
        $declaration === $root->lastChild->firstChild->firstChild);
    foreach ($declaration->childNodes as $child) {
        var_dump($child->nodeType, $child->nodeName, $child->nodeValue, $child->getLineNo(),
            $child->parentNode->nodeName);
    }
    echo $document->saveXML(), "\n";
}
echo simplexml_load_string($xml, options: LIBXML_DTDATTR)->asXML();
"#,
        expected.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn native_xml_notation() {
    super::assert_php(
        r#"<?php
// requires: dom

foreach ([
    '<!NOTATION n SYSTEM "view>gif].exe">',
    '<!NOTATION n PUBLIC "-//Example//Notation">',
    '<!NOTATION n PUBLIC "-//Example//Notation" "display.exe">',
    "<!NOTATION n SYSTEM 'a\"b'>",
] as $decl) {
    $source = "<!DOCTYPE root [<!--before-->$decl<!ELEMENT root EMPTY>]><root/>";
    $legacy = new DOMDocument;
    $legacy->loadXML($source);
    $modern = Dom\XMLDocument::createFromString($source);
    foreach ([$legacy, $modern] as $doc) {
        $map = $doc->doctype->notations;
        $notation = $map->getNamedItem('n');
        var_dump($map->length, $notation->nodeName);
        if ($doc instanceof DOMDocument) {
            var_dump($notation->publicId, $notation->systemId);
        }
        var_dump($doc->doctype->internalSubset);
        echo $doc->saveXML(), "\n";
    }
}
"#,
        r#"int(1)
string(1) "n"
string(0) ""
string(13) "view>gif].exe"
string(35) "<!--before--><!ELEMENT root EMPTY>
"
<?xml version="1.0"?>
<!DOCTYPE root [
<!NOTATION n SYSTEM "view>gif].exe" >
<!--before--><!ELEMENT root EMPTY>
]>
<root/>

int(1)
string(1) "n"
string(35) "<!--before--><!ELEMENT root EMPTY>
"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root [
<!NOTATION n SYSTEM "view>gif].exe" >
<!--before--><!ELEMENT root EMPTY>
]>
<root/>
int(1)
string(1) "n"
string(20) "-//Example//Notation"
string(0) ""
string(35) "<!--before--><!ELEMENT root EMPTY>
"
<?xml version="1.0"?>
<!DOCTYPE root [
<!NOTATION n PUBLIC "-//Example//Notation" >
<!--before--><!ELEMENT root EMPTY>
]>
<root/>

int(1)
string(1) "n"
string(35) "<!--before--><!ELEMENT root EMPTY>
"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root [
<!NOTATION n PUBLIC "-//Example//Notation" >
<!--before--><!ELEMENT root EMPTY>
]>
<root/>
int(1)
string(1) "n"
string(20) "-//Example//Notation"
string(11) "display.exe"
string(35) "<!--before--><!ELEMENT root EMPTY>
"
<?xml version="1.0"?>
<!DOCTYPE root [
<!NOTATION n PUBLIC "-//Example//Notation" "display.exe" >
<!--before--><!ELEMENT root EMPTY>
]>
<root/>

int(1)
string(1) "n"
string(35) "<!--before--><!ELEMENT root EMPTY>
"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root [
<!NOTATION n PUBLIC "-//Example//Notation" "display.exe" >
<!--before--><!ELEMENT root EMPTY>
]>
<root/>
int(1)
string(1) "n"
string(0) ""
string(3) "a"b"
string(35) "<!--before--><!ELEMENT root EMPTY>
"
<?xml version="1.0"?>
<!DOCTYPE root [
<!NOTATION n SYSTEM 'a"b' >
<!--before--><!ELEMENT root EMPTY>
]>
<root/>

int(1)
string(1) "n"
string(35) "<!--before--><!ELEMENT root EMPTY>
"
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE root [
<!NOTATION n SYSTEM 'a"b' >
<!--before--><!ELEMENT root EMPTY>
]>
<root/>
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn c14n_keeps_namespaced_attributes() {
    super::assert_php(
        r#"<?php
$doc = Dom\XMLDocument::createFromString(
    '<r xmlns:p="http://www.w3.org/2000/other/" xml:lang="en" p:flag="yes"><p:k/></r>'
);
$r = $doc->documentElement;
$flag = $r->getAttributeNodeNS('http://www.w3.org/2000/other/', 'flag');
var_dump($doc->C14N(), $doc->C14N(true));
var_dump($flag === $r->getAttributeNodeNS('http://www.w3.org/2000/other/', 'flag'));
var_dump($r->getAttributeNS('http://www.w3.org/XML/1998/namespace', 'lang'));
"#,
        br#"string(85) "<r xmlns:p="http://www.w3.org/2000/other/" p:flag="yes" xml:lang="en"><p:k></p:k></r>"
string(85) "<r xmlns:p="http://www.w3.org/2000/other/" p:flag="yes" xml:lang="en"><p:k></p:k></r>"
bool(true)
string(2) "en"
"#,
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_strings() {
    super::assert_php(
        r#"<?php
// requires: dom simplexml

$documents = [
    '<!--before--><root id="A&amp;B"><child>é&amp;<![CDATA[<>]]></child><?data value?></root><!--after-->',
    '<?xml version="1.0" encoding="utf-8" standalone="no"?><root><child value="&#10;"/></root>',
    "<!--before\rcomment-->\n<root\r\n id=\"multiline\">\n  "
        ."<child>first\nsecond<![CDATA[third\r\nfourth]]></child>\n"
        ."  <?data foo\rbar?>\n</root>\n<!--after\ncomment-->",
];
foreach ($documents as $xml) {
    $doc = new DOMDocument();
    var_dump($doc->loadXML($xml), $doc->documentURI === getcwd().DIRECTORY_SEPARATOR);
    var_dump($doc->encoding, $doc->xmlStandalone, $doc->saveXML());
    var_dump($doc->documentElement->firstChild->getLineNo());
    foreach ([simplexml_load_string($xml), new SimpleXMLElement($xml)] as $sx) {
        $element = dom_import_simplexml($sx);
        var_dump($element->ownerDocument->documentURI, $element->getLineNo(), $sx->asXML());
        $element->setAttribute('shared', 'yes');
        $sx->child['added'] = 'both';
        var_dump((string) $sx['shared'], $element->firstElementChild->getAttribute('added'));
    }
}

function dumpSourceLines(DOMNode|Dom\Node $node): void {
    foreach ($node->childNodes as $child) {
        var_dump($child->nodeName, $child->getLineNo());
        dumpSourceLines($child);
    }
}

$xml = $documents[2];
$legacy = new DOMDocument();
$legacy->loadXML($xml);
dumpSourceLines($legacy);
dumpSourceLines(Dom\XMLDocument::createFromString($xml));

$namespaced = <<<'XML'
<root xmlns="urn:root" xmlns:p="urn:first" xml:lang="en">
  <p:child p:attr="one"/>
  <branch xmlns:p="urn:second" xmlns="">
    <p:child p:attr="two"/>
    <plain/>
  </branch>
</root>
XML;
$legacy->loadXML($namespaced);
var_dump($legacy->saveXML());
$xpath = new DOMXPath($legacy);
$xpath->registerNamespace('second', 'urn:second');
$branch = $legacy->documentElement->lastElementChild;
$rebound = $xpath->query('second:child', $branch)->item(0);
var_dump($branch->namespaceURI, $rebound->namespaceURI, $rebound->getLineNo());
var_dump($rebound->lookupNamespaceURI('p'), $rebound->getAttributeNS('urn:second', 'attr'));
foreach ([simplexml_load_string($namespaced), new SimpleXMLElement($namespaced)] as $sx) {
    var_dump($sx->getDocNamespaces(true), $sx->asXML());
    var_dump((string) $sx->children('p', true)->child->attributes('p', true)->attr);
    $element = dom_import_simplexml($sx);
    var_dump($element->getAttributeNS('http://www.w3.org/XML/1998/namespace', 'lang'));
}

$modern = Dom\XMLDocument::createFromString($namespaced);
$branch = $modern->documentElement->lastElementChild;
$xpath = new Dom\XPath($modern);
var_dump($xpath->query('p:child', $branch)->item(0)->namespaceURI);
var_dump($xpath->query('//p:child', $modern->documentElement)->length);
$declaration = $branch->getAttributeNodeNS('http://www.w3.org/2000/xmlns/', 'p');
var_dump($modern->C14N(), $modern->C14N(true));
var_dump($declaration === $branch->getAttributeNodeNS('http://www.w3.org/2000/xmlns/', 'p'));

$sx = simplexml_load_string($namespaced);
$modernRoot = Dom\import_simplexml($sx);
var_dump($modernRoot->attributes->length, $modernRoot->lookupNamespaceURI('p'));
var_dump($modernRoot->ownerDocument->saveXML($modernRoot), $sx->getDocNamespaces(true));
$modernRoot->appendChild($modernRoot->ownerDocument->createElementNS('urn:root', 'added'));
var_dump($modernRoot->ownerDocument->saveXML($modernRoot), $modernRoot->ownerDocument->xmlEncoding);
"#,
        r##"bool(true)
bool(true)
NULL
bool(false)
string(130) "<?xml version="1.0"?>
<!--before-->
<root id="A&amp;B"><child>&#xE9;&amp;<![CDATA[<>]]></child><?data value?></root>
<!--after-->
"
int(1)
NULL
int(1)
string(130) "<?xml version="1.0"?>
<!--before-->
<root id="A&amp;B"><child>&#xE9;&amp;<![CDATA[<>]]></child><?data value?></root>
<!--after-->
"
string(3) "yes"
string(4) "both"
NULL
int(1)
string(130) "<?xml version="1.0"?>
<!--before-->
<root id="A&amp;B"><child>&#xE9;&amp;<![CDATA[<>]]></child><?data value?></root>
<!--after-->
"
string(3) "yes"
string(4) "both"
bool(true)
bool(true)
string(5) "utf-8"
bool(false)
string(91) "<?xml version="1.0" encoding="utf-8" standalone="no"?>
<root><child value="&#10;"/></root>
"
int(1)
NULL
int(1)
string(91) "<?xml version="1.0" encoding="utf-8" standalone="no"?>
<root><child value="&#10;"/></root>
"
string(3) "yes"
string(4) "both"
NULL
int(1)
string(91) "<?xml version="1.0" encoding="utf-8" standalone="no"?>
<root><child value="&#10;"/></root>
"
string(3) "yes"
string(4) "both"
bool(true)
bool(true)
NULL
bool(false)
string(168) "<?xml version="1.0"?>
<!--before
comment-->
<root id="multiline">
  <child>first
second<![CDATA[third
fourth]]></child>
  <?data foo
bar?>
</root>
<!--after
comment-->
"
int(4)
NULL
int(3)
string(168) "<?xml version="1.0"?>
<!--before
comment-->
<root id="multiline">
  <child>first
second<![CDATA[third
fourth]]></child>
  <?data foo
bar?>
</root>
<!--after
comment-->
"
string(3) "yes"
string(4) "both"
NULL
int(3)
string(168) "<?xml version="1.0"?>
<!--before
comment-->
<root id="multiline">
  <child>first
second<![CDATA[third
fourth]]></child>
  <?data foo
bar?>
</root>
<!--after
comment-->
"
string(3) "yes"
string(4) "both"
string(8) "#comment"
int(1)
string(4) "root"
int(3)
string(5) "#text"
int(4)
string(5) "child"
int(4)
string(5) "#text"
int(5)
string(14) "#cdata-section"
int(5)
string(5) "#text"
int(7)
string(4) "data"
int(7)
string(5) "#text"
int(8)
string(8) "#comment"
int(10)
string(8) "#comment"
int(1)
string(4) "root"
int(3)
string(5) "#text"
int(4)
string(5) "child"
int(4)
string(5) "#text"
int(5)
string(14) "#cdata-section"
int(5)
string(5) "#text"
int(7)
string(4) "data"
int(7)
string(5) "#text"
int(8)
string(8) "#comment"
int(10)
string(208) "<?xml version="1.0"?>
<root xmlns="urn:root" xmlns:p="urn:first" xml:lang="en">
  <p:child p:attr="one"/>
  <branch xmlns:p="urn:second" xmlns="">
    <p:child p:attr="two"/>
    <plain/>
  </branch>
</root>
"
NULL
string(10) "urn:second"
int(4)
string(10) "urn:second"
string(3) "two"
array(2) {
  [""]=>
  string(8) "urn:root"
  ["p"]=>
  string(9) "urn:first"
}
string(208) "<?xml version="1.0"?>
<root xmlns="urn:root" xmlns:p="urn:first" xml:lang="en">
  <p:child p:attr="one"/>
  <branch xmlns:p="urn:second" xmlns="">
    <p:child p:attr="two"/>
    <plain/>
  </branch>
</root>
"
string(3) "one"
string(2) "en"
array(2) {
  [""]=>
  string(8) "urn:root"
  ["p"]=>
  string(9) "urn:first"
}
string(208) "<?xml version="1.0"?>
<root xmlns="urn:root" xmlns:p="urn:first" xml:lang="en">
  <p:child p:attr="one"/>
  <branch xmlns:p="urn:second" xmlns="">
    <p:child p:attr="two"/>
    <plain/>
  </branch>
</root>
"
string(3) "one"
string(2) "en"
string(10) "urn:second"
int(1)
string(210) "<root xmlns="urn:root" xmlns:p="urn:first" xml:lang="en">
  <p:child p:attr="one"></p:child>
  <branch xmlns="" xmlns:p="urn:second">
    <p:child p:attr="two"></p:child>
    <plain></plain>
  </branch>
</root>"
string(210) "<root xmlns="urn:root" xml:lang="en">
  <p:child xmlns:p="urn:first" p:attr="one"></p:child>
  <branch xmlns="">
    <p:child xmlns:p="urn:second" p:attr="two"></p:child>
    <plain></plain>
  </branch>
</root>"
bool(true)
int(3)
string(9) "urn:first"
string(185) "<root xmlns="urn:root" xmlns:p="urn:first" xml:lang="en">
  <p:child p:attr="one"/>
  <branch xmlns:p="urn:second" xmlns="">
    <p:child p:attr="two"/>
    <plain/>
  </branch>
</root>"
array(2) {
  [""]=>
  string(8) "urn:root"
  ["p"]=>
  string(9) "urn:first"
}
string(193) "<root xmlns="urn:root" xmlns:p="urn:first" xml:lang="en">
  <p:child p:attr="one"/>
  <branch xmlns:p="urn:second" xmlns="">
    <p:child p:attr="two"/>
    <plain/>
  </branch>
<added/></root>"
NULL
"##
        .as_bytes(),
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-simplexml"))]
#[test]
fn native_xml_typed_attlist() {
    let (dom_warnings, simplexml_warnings) = if super::libxml_2_15() {
        (
            r#"
Warning: DOMDocument::loadXML(): ID  already defined in Entity, line: 11 in /case.php on line 20

Warning: Dom\XMLDocument::createFromString(): ID  already defined in Entity, line: 11 in /case.php on line 21
"#,
            r#"
Warning: simplexml_load_string(): element item: validity error : ID  already defined in /case.php on line 36

Warning: simplexml_load_string():   <item key="  omega "/><item key="    "/> in /case.php on line 36

Warning: simplexml_load_string():                                         ^ in /case.php on line 36
"#,
        )
    } else {
        (r#""#, r#""#)
    };
    super::assert_php(
        r#"<?php
// requires: dom simplexml

$xml = <<<'XML'
<!DOCTYPE p:root [
<!ENTITY image SYSTEM "image.gif" NDATA gif>
<!NOTATION gif SYSTEM "image/gif">
<!ATTLIST p:root p:key ID #IMPLIED ref IDREF #IMPLIED refs IDREFS #REQUIRED
                 token NMTOKEN #IMPLIED tokens NMTOKENS #IMPLIED
                 image ENTITY #IMPLIED images ENTITIES #IMPLIED>
<!ATTLIST item key ID #REQUIRED>
]>
<p:root xmlns:p="urn:test" p:key="  alpha  " ref="  alpha " refs=" alpha    omega  "
        token=" a " tokens="  one   two " image=" image " images=" image   image ">
  <item key="  omega "/><item key="    "/>
</p:root>
XML;

$legacy = new DOMDocument;
$legacy->loadXML($xml);
$modern = Dom\XMLDocument::createFromString($xml);
foreach ([$legacy, $modern] as $document) {
    var_dump($document->doctype->internalSubset);
    foreach (['alpha', 'omega', ''] as $id) {
        var_dump($document->getElementById($id)?->nodeName);
    }
    foreach ($document->documentElement->attributes as $attribute) {
        if ($attribute->namespaceURI === 'http://www.w3.org/2000/xmlns/') {
            continue;
        }
        var_dump($attribute->localName, $attribute->value, $attribute->isId());
    }
    var_dump($document->documentElement->lastElementChild->getAttributeNode('key')->isId());
    echo $document->saveXML(), "\n";
}
echo simplexml_load_string($xml)->asXML();

libxml_use_internal_errors(true);
$legacy->loadXML('<!DOCTYPE root [<!ATTLIST root key ID #IMPLIED>]><root key="alpha"><item xml:id="alpha"/></root>');
var_dump($legacy->getElementById('alpha')?->nodeName, $legacy->documentElement->firstChild->getAttributeNode('xml:id')->isId());
foreach (libxml_get_errors() as $error) {
    var_dump($error->code);
}
libxml_clear_errors();
"#,
        [
            dom_warnings,
            r#"string(358) "<!ENTITY image SYSTEM "image.gif" NDATA gif>
<!ATTLIST p:root p:key ID #IMPLIED>
<!ATTLIST p:root ref IDREF #IMPLIED>
<!ATTLIST p:root refs IDREFS #REQUIRED>
<!ATTLIST p:root token NMTOKEN #IMPLIED>
<!ATTLIST p:root tokens NMTOKENS #IMPLIED>
<!ATTLIST p:root image ENTITY #IMPLIED>
<!ATTLIST p:root images ENTITIES #IMPLIED>
<!ATTLIST item key ID #REQUIRED>
"
string(6) "p:root"
string(4) "item"
NULL
string(3) "key"
string(5) "alpha"
bool(true)
string(3) "ref"
string(5) "alpha"
bool(false)
string(4) "refs"
string(11) "alpha omega"
bool(false)
string(5) "token"
string(1) "a"
bool(false)
string(6) "tokens"
string(7) "one two"
bool(false)
string(5) "image"
string(5) "image"
bool(false)
string(6) "images"
string(11) "image image"
bool(false)
bool(false)
<?xml version="1.0"?>
<!DOCTYPE p:root [
<!NOTATION gif SYSTEM "image/gif" >
<!ENTITY image SYSTEM "image.gif" NDATA gif>
<!ATTLIST p:root p:key ID #IMPLIED>
<!ATTLIST p:root ref IDREF #IMPLIED>
<!ATTLIST p:root refs IDREFS #REQUIRED>
<!ATTLIST p:root token NMTOKEN #IMPLIED>
<!ATTLIST p:root tokens NMTOKENS #IMPLIED>
<!ATTLIST p:root image ENTITY #IMPLIED>
<!ATTLIST p:root images ENTITIES #IMPLIED>
<!ATTLIST item key ID #REQUIRED>
]>
<p:root xmlns:p="urn:test" p:key="alpha" ref="alpha" refs="alpha omega" token="a" tokens="one two" image="image" images="image image">
  <item key="omega"/><item key=""/>
</p:root>

string(358) "<!ENTITY image SYSTEM "image.gif" NDATA gif>
<!ATTLIST p:root p:key ID #IMPLIED>
<!ATTLIST p:root ref IDREF #IMPLIED>
<!ATTLIST p:root refs IDREFS #REQUIRED>
<!ATTLIST p:root token NMTOKEN #IMPLIED>
<!ATTLIST p:root tokens NMTOKENS #IMPLIED>
<!ATTLIST p:root image ENTITY #IMPLIED>
<!ATTLIST p:root images ENTITIES #IMPLIED>
<!ATTLIST item key ID #REQUIRED>
"
string(6) "p:root"
string(4) "item"
NULL
string(3) "key"
string(5) "alpha"
bool(true)
string(3) "ref"
string(5) "alpha"
bool(false)
string(4) "refs"
string(11) "alpha omega"
bool(false)
string(5) "token"
string(1) "a"
bool(false)
string(6) "tokens"
string(7) "one two"
bool(false)
string(5) "image"
string(5) "image"
bool(false)
string(6) "images"
string(11) "image image"
bool(false)
bool(false)
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE p:root [
<!NOTATION gif SYSTEM "image/gif" >
<!ENTITY image SYSTEM "image.gif" NDATA gif>
<!ATTLIST p:root p:key ID #IMPLIED>
<!ATTLIST p:root ref IDREF #IMPLIED>
<!ATTLIST p:root refs IDREFS #REQUIRED>
<!ATTLIST p:root token NMTOKEN #IMPLIED>
<!ATTLIST p:root tokens NMTOKENS #IMPLIED>
<!ATTLIST p:root image ENTITY #IMPLIED>
<!ATTLIST p:root images ENTITIES #IMPLIED>
<!ATTLIST item key ID #REQUIRED>
]>
<p:root xmlns:p="urn:test" p:key="alpha" ref="alpha" refs="alpha omega" token="a" tokens="one two" image="image" images="image image">
  <item key="omega"/><item key=""/>
</p:root>
"#,
            simplexml_warnings,
            r#"<?xml version="1.0"?>
<!DOCTYPE p:root [
<!NOTATION gif SYSTEM "image/gif" >
<!ENTITY image SYSTEM "image.gif" NDATA gif>
<!ATTLIST p:root p:key ID #IMPLIED>
<!ATTLIST p:root ref IDREF #IMPLIED>
<!ATTLIST p:root refs IDREFS #REQUIRED>
<!ATTLIST p:root token NMTOKEN #IMPLIED>
<!ATTLIST p:root tokens NMTOKENS #IMPLIED>
<!ATTLIST p:root image ENTITY #IMPLIED>
<!ATTLIST p:root images ENTITIES #IMPLIED>
<!ATTLIST item key ID #REQUIRED>
]>
<p:root xmlns:p="urn:test" p:key="alpha" ref="alpha" refs="alpha omega" token="a" tokens="one two" image="image" images="image image">
  <item key="omega"/><item key=""/>
</p:root>
string(4) "root"
bool(false)
int(513)
"#,
        ].concat().as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn native_xml_typed_attribute_references() {
    let (is_id, by_id) = if super::libxml_2_15() {
        (
            r#"bool(false)
"#,
            r#"NULL
NULL
"#,
        )
    } else {
        (
            r#"bool(true)
"#,
            r#"string(4) "root"
string(4) "root"
"#,
        )
    };
    super::assert_php(
        r#"<?php
// requires: dom

$xml = <<<'XML'
<!DOCTYPE root [
<!ENTITY gap ' spaced  value '>
<!ATTLIST root key ID #IMPLIED refs NMTOKENS #IMPLIED chars NMTOKENS #IMPLIED>
]>
<root key=" a &gap; &amp; b " refs=" &#32; a&#x9;  &gap;  &#10;b "
      chars=" &#32; a&#x9;   &#10;b "/>
XML;

$legacy = new DOMDocument;
$legacy->loadXML($xml);
$modern = Dom\XMLDocument::createFromString($xml);
foreach ([$legacy, $modern] as $document) {
    $root = $document->documentElement;
    foreach (['key', 'refs', 'chars'] as $name) {
        $attribute = $root->getAttributeNode($name);
        var_dump($attribute->value, $attribute->isId());
        foreach ($attribute->childNodes as $child) {
            var_dump($child->nodeType, $child->nodeName, $child->nodeValue);
        }
    }
    echo $document->saveXML(), "\n";
    $expanded = $root->getAttribute('key');
    $lexical = 'a &gap; &#38; b';
    foreach ([$expanded, $lexical] as $key) {
        var_dump($document->getElementById($key)?->nodeName);
    }
    $root->appendChild($document->createElement('child'));
    foreach ([$expanded, $lexical] as $key) {
        var_dump($document->getElementById($key)?->nodeName);
    }
}
"#,
        [
            r#"string(21) "a  spaced  value  & b"
"#,
            is_id,
            "int(3)\nstring(5) \"#text\"\nstring(2) \"a \"\nint(5)\nstring(3) \"gap\"\nNULL\nint(3)\nstring(5) \"#text\"\nstring(4) \" & b\"\nstring(21) \"a\t  spaced  value  \nb\"\nbool(false)\nint(3)\nstring(5) \"#text\"\nstring(3) \"a\t \"\nint(5)\nstring(3) \"gap\"\nNULL\nint(3)\nstring(5) \"#text\"\nstring(3) \" \nb\"\nstring(5) \"a\t \nb\"\nbool(false)\nint(3)\nstring(5) \"#text\"\nstring(5) \"a\t \nb\"\n<?xml version=\"1.0\"?>\n<!DOCTYPE root [\n<!ENTITY gap \" spaced  value \">\n<!ATTLIST root key ID #IMPLIED>\n<!ATTLIST root refs NMTOKENS #IMPLIED>\n<!ATTLIST root chars NMTOKENS #IMPLIED>\n]>\n<root key=\"a &gap; &amp; b\" refs=\"a&#9; &gap; &#10;b\" chars=\"a&#9; &#10;b\"/>\n\nNULL\n",
            by_id,
            r#"NULL
string(21) "a  spaced  value  & b"
"#,
            is_id,
            "int(3)\nstring(5) \"#text\"\nstring(2) \"a \"\nint(5)\nstring(3) \"gap\"\nNULL\nint(3)\nstring(5) \"#text\"\nstring(4) \" & b\"\nstring(21) \"a\t  spaced  value  \nb\"\nbool(false)\nint(3)\nstring(5) \"#text\"\nstring(3) \"a\t \"\nint(5)\nstring(3) \"gap\"\nNULL\nint(3)\nstring(5) \"#text\"\nstring(3) \" \nb\"\nstring(5) \"a\t \nb\"\nbool(false)\nint(3)\nstring(5) \"#text\"\nstring(5) \"a\t \nb\"\n<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE root [\n<!ENTITY gap \" spaced  value \">\n<!ATTLIST root key ID #IMPLIED>\n<!ATTLIST root refs NMTOKENS #IMPLIED>\n<!ATTLIST root chars NMTOKENS #IMPLIED>\n]>\n<root key=\"a &gap; &amp; b\" refs=\"a&#9; &gap; &#10;b\" chars=\"a&#9; &#10;b\"/>\nNULL\n",
            by_id,
            r#"NULL
"#,
        ].concat().as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn owner_document_after_replace() {
    super::assert_php(
        r#"<?php
// A node wrapper owns the document it was reached through. `loadXML()` (and
// load/loadFile/loadHTML/loadHTMLFile) replaces the document node the wrapper
// points at, and the wrapper keeps answering for that node, so the object
// cache must stop returning it: the node now belongs to the *old* tree, which
// `$root` keeps alive through its own document reference.
$d = new DOMDocument();
$d->loadXML('<old><a/></old>');
$root = $d->documentElement;
$before = $root->ownerDocument;
var_dump($before === $d);
$d->loadXML('<new/>');
$after = $root->ownerDocument;
var_dump($after === $d);
var_dump($after === $before);
var_dump($after->documentElement === $root);
var_dump($after->documentElement->nodeName);
echo $after->saveXML();
echo $d->saveXML();
"#,
        r#"bool(true)
bool(false)
bool(false)
bool(true)
string(3) "old"
<?xml version="1.0"?>
<old><a/></old>
<?xml version="1.0"?>
<new/>
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn processing_instruction() {
    super::assert_php(
        r#"<?php
// requires: dom

$doc = new DOMDocument;
$root = $doc->appendChild($doc->createElement('root'));
$root->appendChild($doc->createProcessingInstruction('omitted'));
$root->appendChild($doc->createProcessingInstruction('explicit', ''));
$root->appendChild(new DOMProcessingInstruction('constructed'));
echo $doc->saveXML();

foreach ([
    fn() => new DOMProcessingInstruction('invalid target'),
    fn() => Dom\XMLDocument::createEmpty()->createProcessingInstruction('target', 'a?>b'),
] as $create) {
    try {
        $create();
    } catch (DOMException $error) {
        var_dump($error->getCode(), $error->getMessage());
    }
}
"#,
        r#"<?xml version="1.0"?>
<root><?omitted?><?explicit ?><?constructed?></root>
int(5)
string(23) "Invalid Character Error"
int(5)
string(57) "Invalid character sequence "?>" in processing instruction"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn xml_override_encoding() {
    let encoding = if super::libxml_2_15() {
        r#"string(5) "UTF-8"
"#
    } else {
        r#"string(5) "utf-8"
"#
    };
    super::assert_php(
        r#"<?php
// requires: dom

$xml = '<?xml version="1.0" encoding="UTF-8"?><root>' . "\xc3\xa9\x80" . '</root>';
$document = Dom\XMLDocument::createFromString($xml, overrideEncoding: 'Windows-1252');
var_dump($document->charset, bin2hex($document->documentElement->textContent));

$xml = '<?xml version="1.0" encoding="ISO-8859-1"?><root>é</root>';
$document = Dom\XMLDocument::createFromString($xml, overrideEncoding: 'utf-8');
var_dump($document->charset, bin2hex($document->documentElement->textContent));
"#,
        [
            r#"string(12) "Windows-1252"
string(14) "c383c2a9e282ac"
"#,
            encoding,
            r#"string(4) "c3a9"
"#,
        ]
        .concat()
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn xpath_fiber_callbacks() {
    super::assert_php(
        r#"<?php
// requires: dom

// Each suspended evaluation keeps its own callback registration table.
function pause_eval(string $name): string {
    return Fiber::suspend("park:$name");
}
function finish_a(): string { return 'only-a'; }
function finish_b(): string { return 'only-b'; }
function xpath_job(string $name): string {
    $doc = new DOMDocument();
    $doc->loadXML("<root name='$name'/>");
    $xpath = new DOMXPath($doc);
    $xpath->registerNamespace('php', 'http://php.net/xpath');
    $xpath->registerPHPFunctions(['pause_eval', 'finish_' . $name]);
    return $xpath->evaluate("concat(php:function('pause_eval', string(/root/@name)), php:function(concat('finish_', /root/@name)))");
}
$a = new Fiber(fn () => xpath_job('a'));
$b = new Fiber(fn () => xpath_job('b'));
echo $a->start(), "\n";
echo $b->start(), "\n";
$a->resume('answer-a');
echo $a->getReturn(), "\n";
$b->resume('answer-b');
echo $b->getReturn(), "\n";
"#,
        b"park:a\npark:b\nanswer-aonly-a\nanswer-bonly-b\n",
        0,
    );
}
