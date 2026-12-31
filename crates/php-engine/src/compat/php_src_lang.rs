#[test]
fn case_030() {
    super::assert_php(
        r#"<?php
class foo {
    public $Name;
    function __construct($name) {
        $GLOBALS['List']= &$this;
        $this->Name = $name;
        $GLOBALS['List']->echoName();
    }

    function echoName() {
        $GLOBALS['names'][]=$this->Name;
    }
}

function &foo2(&$foo) {
    return $foo;
}

$bar1 =new foo('constructor');
$bar1->Name = 'outside';
$bar1->echoName();
$List->echoName();

$foo = new foo('constructor');
$bar1 =& foo2($foo);
$bar1->Name = 'outside';
$bar1->echoName();

$List->echoName();

print ($names==array('constructor','outside','outside','constructor','outside','outside')) ? 'success':'failure';
"#,
        b"success",
        0,
    );
}

#[test]
fn case_038() {
    super::assert_php(
        r#"<?php
class MyException extends Exception {
    function __construct($errstr, $errno=0, $errfile='', $errline=0) {
        parent::__construct($errstr, $errno);
        $this->file = $errfile;
        $this->line = $errline;
    }
}

function Error2Exception($errno, $errstr, $errfile, $errline) {
    throw new MyException($errstr, $errno);
}

set_error_handler('Error2Exception');
try {
    $con = fopen('/tmp/a_file_that_does_not_exist', 'r');
} catch (Exception $e) {
    $trace = $e->getTrace();
    var_dump($trace[0]['function']);
    var_dump($trace[1]['function']);
}
"#,
        b"string(15) \"Error2Exception\"\nstring(5) \"fopen\"\n",
        0,
    );
}

#[test]
fn case_039() {
    super::assert_php(
        r#"<?php
interface Catchable {}

class MyException extends Exception implements Catchable {
    function __construct($errstr, $errno, $errfile, $errline) {
        parent::__construct($errstr, $errno);
        $this->file = $errfile;
        $this->line = $errline;
    }
}

function Error2Exception($errno, $errstr, $errfile, $errline) {
    throw new MyException($errstr, $errno, $errfile, $errline);
}

set_error_handler('Error2Exception');
try {
    $con = fopen('/tmp/a_file_that_does_not_exist', 'r');
} catch (Catchable $e) {
    echo "Catchable\n";
} catch (Exception $e) {
    echo "Exception\n";
}
"#,
        b"Catchable\n",
        0,
    );
}

#[test]
fn branch_subject_order() {
    super::assert_php(
        r#"<?php
// C1 regression: branch subjects, case order, and live-CV mutation.
$emit = function (string $name, $value): void {
    echo $name, '=', var_export($value, true), "\n";
};

$values = ['01', '1e0', 1, 1.0, true, null, NAN];
foreach ($values as $value) {
    $emit('match-' . var_export($value, true), match ($value) {
        '01' => 's01', '1e0' => 'sci', 1 => 'int', 1.0 => 'float',
        true => 'true', null => 'null', NAN => 'nan', default => 'other',
    });
    $result = 'other';
    switch ($value) {
        case '01': $result = 's01'; break;
        case '1e0': $result = 'sci'; break;
        case 1: $result = 'int'; break;
        case 1.0: $result = 'float'; break;
        case true: $result = 'true'; break;
        case null: $result = 'null'; break;
        case NAN: $result = 'nan'; break;
    }
    $emit('switch-' . var_export($value, true), $result);
}

$calls = 0;
$helper = function (&$value) use (&$calls): int {
    ++$calls;
    $value = 2;
    return 12;
};
$x = 1;
$emit('live-cv', [match ($x) { $helper($x) => 'helper', 1 => 'one', 2 => 'two', default => 'other' }, $x, $calls]);
$emit('fixed-return', [match (1) { (function () use (&$calls): int { ++$calls; return 12; })() => 'helper', 1 => 'one', default => 'other' }, $calls]);

$log = [];
$x = 2;
$emit('case-order', [match ($x) {
    (function () use (&$log) { $log[] = 'a'; return 1; })() => 'a',
    (function () use (&$log) { $log[] = 'b'; return 2; })() => 'b',
    default => 'd',
}, $log]);
"#,
        b"match-'01'='s01'\nswitch-'01'='s01'\nmatch-'1e0'='sci'\nswitch-'1e0'='s01'\nmatch-1='int'\nswitch-1='s01'\nmatch-1.0='float'\nswitch-1.0='s01'\nmatch-true='true'\nswitch-true='s01'\nmatch-NULL='null'\nswitch-NULL='null'\nmatch-NAN='other'\nswitch-NAN='true'\nlive-cv=array (\n  0 => 'two',\n  1 => 2,\n  2 => 1,\n)\nfixed-return=array (\n  0 => 'one',\n  1 => 2,\n)\ncase-order=array (\n  0 => 'b',\n  1 => \n  array (\n    0 => 'a',\n    1 => 'b',\n  ),\n)\n",
        0,
    );
}

#[test]
fn bug24783() {
    super::assert_php(
        r#"<?php
error_reporting(E_ALL);
$arr = array("foo\0bar" => "foo\0bar");
foreach ($arr as $key => $val) {
    echo strlen($key), ': ';
    echo urlencode($key), ' => ', urlencode($val), "\n";
}
"#,
        b"7: foo%00bar => foo%00bar\n",
        0,
    );
}

#[test]
fn bug24951() {
    super::assert_php(
        r#"<?php
function test($s, $mode) {
    return (($mode & PHP_OUTPUT_HANDLER_START) ? '[' : '') . $s . (($mode & PHP_OUTPUT_HANDLER_END) ? "]\n" : '');
}
function t1() {
    ob_start('test');
    echo 'Hello from t1 1 ';
    echo 'Hello from t1 2 ';
    ob_end_flush();
}
function t2() {
    ob_start('test');
    echo 'Hello from t2 1 ';
    ob_flush();
    echo 'Hello from t2 2 ';
    ob_end_flush();
}
function t3() {
    ob_start('test');
    echo 'Hello from t3 1 ';
    ob_clean();
    echo 'Hello from t3 2 ';
    ob_end_flush();
}
t1(); echo "\n";
t2(); echo "\n";
t3(); echo "\n";
"#,
        b"[Hello from t1 1 Hello from t1 2 ]\n\n[Hello from t2 1 Hello from t2 2 ]\n\nHello from t3 2 ]\n\n",
        0,
    );
}

#[test]
fn bug79792() {
    super::assert_php(
        r#"<?php
$a = [42];
foreach ($a as &$c) {
    // Make the array empty.
    unset($a[0]);
    // Destroy the array.
    $a = null;
}
?>
===DONE===
"#,
        r#"
Warning: foreach() argument must be of type array|object, null given in /case.php on line 3
===DONE===
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn builtin_method_variance_binding() {
    super::assert_php(
        r#"<?php

var_dump(class_exists(OrdinaryDate::class, false));
class OrdinaryDate extends DateTime
{
    public function newMethod(): UnusedType {}
}

var_dump(class_exists(DeferredDate::class, false));
spl_autoload_register(static function ($name) {
    echo "autoload $name\n";
    if ($name === 'DateResult') {
        class DateResult extends DateTime {}
    }
});
class DeferredDate extends DateTime
{
    public static function createFromFormat($format, $datetime, $timezone = null): DateResult {}
}
var_dump(class_exists(DeferredDate::class, false));

echo "before invalid declaration\n";
class InvalidDate extends DateTime
{
    public static function createFromFormat($format, $datetime, $timezone = null): UnavailableDate {}
}
"#,
        r#"bool(true)
bool(false)
autoload DateResult
bool(true)
before invalid declaration
autoload UnavailableDate

Fatal error: Could not check compatibility between InvalidDate::createFromFormat($format, $datetime, $timezone = null): UnavailableDate and DateTime::createFromFormat(string $format, string $datetime, ?DateTimeZone $timezone = null): DateTime|false, because class UnavailableDate is not available in /case.php on line 25
Stack trace:
#0 {main}
"#.as_bytes(),
        255,
    );
}

#[test]
fn compare_objects_basic2() {
    super::assert_php(
        r#"<?php
date_default_timezone_set('Europe/London');
echo "Simple test comparing two objects with different compare callback handler\n";
class X {}
$obj1 = new X();
$obj2 = new DateTime('2009-02-12 12:47:41 GMT');
var_dump($obj1 == $obj2);
"#,
        b"Simple test comparing two objects with different compare callback handler\nbool(false)\n",
        0,
    );
}

#[test]
fn compiler_dispatch_probes() {
    super::assert_php(
        super::shared::PHP_SRC_LANG_COMPILER_DISPATCH_PROBES,
        r#"D["strict-int","strict-string","first","fallback",1,"nonzero",2,2,"reference","safe","cleanup","switch-one","eval-hit"]
D["strict-int","strict-string","first","small",4,"nonzero",2,2,"reference","safe","cleanup-fallback","switch-small","eval-miss"]
D["strict-int","strict-string","first","small",8,"nonzero",2,2,"reference","safe","cleanup-fallback","switch-small","eval-miss"]
D["strict-int","strict-string","first","small",16,"nonzero",2,2,"reference","safe","cleanup-fallback","switch-default","eval-miss"]
D["strict-int","strict-string","first","fallback",-1,"nonzero",2,2,"reference","safe","cleanup-fallback","switch-default","eval-miss"]
"#.as_bytes(),
        0,
    );
}

#[test]
fn date_interval_json_gh20503() {
    super::assert_php(
        r#"<?php
// requires: date json
if (ini_get('zend.max_allowed_stack_size') === false) {
    exit;
}
$interval = new DateInterval('P1W');
$interval->prop = $interval;
var_dump(json_encode($interval), json_last_error_msg());

$nested = new DateInterval('P1D');
$nested->prop = [$nested];
var_dump(json_encode($nested), json_last_error_msg());
"#,
        r#"
Deprecated: Creation of dynamic property DateInterval::$prop is deprecated in /case.php on line 7
bool(false)
string(28) "Maximum stack depth exceeded"

Deprecated: Creation of dynamic property DateInterval::$prop is deprecated in /case.php on line 11
bool(false)
string(18) "Recursion detected"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_adopted_subtree_lifetime() {
    super::assert_php(
        r#"<?php
$source = Dom\XMLDocument::createFromString(
    '<source xmlns:p="urn:example"><p:branch><p:leaf p:id="value"/></p:branch></source>'
);
$branch = $source->documentElement->firstChild;
$leaf = $branch->firstChild;
$attribute = $leaf->getAttributeNodeNS('urn:example', 'id');
$value = $attribute->firstChild;
$target = Dom\XMLDocument::createEmpty();
$target->appendChild($target->adoptNode($branch));
var_dump($leaf->ownerDocument === $target, $attribute->ownerDocument === $target);
unset($source, $branch, $leaf, $target);
var_dump($value->parentNode === $attribute, $attribute->namespaceURI, $attribute->prefix);
unset($attribute);
var_dump($value->data, $value->parentNode->ownerElement->namespaceURI);
"#,
        r#"bool(true)
bool(true)
bool(true)
string(11) "urn:example"
string(1) "p"
string(5) "value"
string(11) "urn:example"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_attribute_id() {
    super::assert_php(
        r#"<?php
$doc = new DOMDocument;
$doc->loadXML('<!DOCTYPE root [<!ATTLIST root key ID #IMPLIED>]><root key="a" other="b"/>');
$root = $doc->documentElement;
$key = $root->getAttributeNode('key');
$other = $root->getAttributeNode('other');
var_dump($key->isId(), $other->isId());
$root->setIdAttributeNode($other, true);
var_dump($other->isId(), $doc->getElementById('b') === $root);
$root->setIdAttribute('key', false);
var_dump($key->isId(), $doc->getElementById('a'));
$root->removeAttributeNode($other);
var_dump($other->isId(), $doc->getElementById('b'));
"#,
        b"bool(true)\nbool(false)\nbool(true)\nbool(true)\nbool(false)\nNULL\nbool(true)\nNULL\n",
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_attribute_namespaces() {
    super::assert_php(
        r#"<?php
// requires: dom
$doc = new DOMDocument();
$doc->loadXML('<root xmlns:a="urn:a" a:test="one" test="two"/>');
$root = $doc->documentElement;
foreach ($root->getAttributeNames() as $name) {
    var_dump($root->getAttributeNode($name)->nodeName);
}
var_dump($root->getAttributeNS('http://www.w3.org/2000/xmlns/', 'a'));
var_dump($root->hasAttributeNS('http://www.w3.org/2000/xmlns/', 'a'));
"#,
        b"string(7) \"xmlns:a\"\nstring(6) \"a:test\"\nstring(4) \"test\"\nstring(5) \"urn:a\"\nbool(true)\n",
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_c14n_subtree_xpath() {
    super::assert_php(
        r#"<?php
// requires: dom
$doc = new DOMDocument();
$doc->loadXML('<root xmlns:x="urn:x"><x:item a="b">text</x:item><other/></root>');
$item = $doc->getElementsByTagNameNS('urn:x', 'item')->item(0);
var_dump($doc->C14N(), $item->C14N());
var_dump($doc->C14N(false, false, [
    'query' => '//x:item | //x:item/@* | //x:item/text() | //x:item/namespace::*',
    'namespaces' => ['x' => 'urn:x'],
]));
"#,
        r#"string(71) "<root xmlns:x="urn:x"><x:item a="b">text</x:item><other></other></root>"
string(43) "<x:item xmlns:x="urn:x" a="b">text</x:item>"
string(43) "<x:item xmlns:x="urn:x" a="b">text</x:item>"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_dtd_native_nodes() {
    super::assert_php(
        r#"<?php
// requires: dom

// Standalone DTDs have no hidden document. Releasing them uses the DTD
// destructor rather than walking shared declaration tables as ordinary nodes.
foreach ([new DOMImplementation(), new Dom\Implementation()] as $implementation) {
    for ($i = 0; $i < 3; $i++) {
        $dtd = $implementation->createDocumentType('root', 'public', 'system');
        var_dump(get_class($dtd), $dtd->nodeType, $dtd->nodeName);
        var_dump($dtd->name, $dtd->publicId, $dtd->systemId);
        var_dump($dtd->ownerDocument, $dtd->parentNode, $dtd->baseURI);
        $entities = $dtd->entities;
        $notations = $dtd->notations;
        $children = $dtd->childNodes;
        unset($dtd);
        // Maps/lists must retain the wrapper which owns their native DTD.
        var_dump($entities->length, $notations->length, $children->length);
        unset($entities, $notations, $children);
    }
}

// A DTD's namespace/content/attribute offsets contain declaration tables,
// not the corresponding xmlNode fields. Exercise nonempty tables and retain
// declaration wrappers beyond the document wrapper's lifetime.
$xml = '<!DOCTYPE root [<!ELEMENT root EMPTY><!ENTITY e "value">'
    . '<!NOTATION n SYSTEM "notation">]><root/>';
foreach ([false, true] as $modern) {
    $implementation = $modern ? new Dom\Implementation() : new DOMImplementation();
    if ($modern) {
        $document = Dom\XMLDocument::createFromString($xml);
    } else {
        $document = new DOMDocument();
        $document->loadXML($xml);
    }
    $dtd = $document->doctype;
    if (!$modern) {
        var_dump($dtd->namespaceURI, $dtd->prefix, $dtd->localName);
    }
    foreach (['root', 'other'] as $name) {
        $other = $implementation->createDocumentType($name, '', '');
        var_dump($dtd->isEqualNode($other));
        unset($other);
    }
    $entity = $dtd->entities->getNamedItem('e');
    $notation = $modern ? null : $dtd->notations->getNamedItem('n');
    unset($document, $dtd);
    var_dump($entity->nodeName, $entity->textContent);
    if ($notation !== null) {
        var_dump($notation->nodeName, $notation->systemId);
    }
    unset($entity, $notation);
}

// GH-25268: declarations cannot be cloned into ordinary native nodes.
$document = Dom\XMLDocument::createFromString($xml);
foreach ([$document->doctype->entities->getNamedItem('e'), $document->doctype->childNodes[0]] as $declaration) {
    $copy = clone $declaration;
    try {
        var_dump($copy->nodeName);
    } catch (DOMException $error) {
        echo $error::class, ': ', $error->getMessage(), "\n";
    }
    try {
        var_dump($declaration->cloneNode());
    } catch (DOMException $error) {
        echo $error::class, ': ', $error->getMessage(), "\n";
    }
}
"#,
        r#"string(15) "DOMDocumentType"
int(10)
string(4) "root"
string(4) "root"
string(6) "public"
string(6) "system"
NULL
NULL
NULL
int(0)
int(0)
int(0)
string(15) "DOMDocumentType"
int(10)
string(4) "root"
string(4) "root"
string(6) "public"
string(6) "system"
NULL
NULL
NULL
int(0)
int(0)
int(0)
string(15) "DOMDocumentType"
int(10)
string(4) "root"
string(4) "root"
string(6) "public"
string(6) "system"
NULL
NULL
NULL
int(0)
int(0)
int(0)
string(16) "Dom\DocumentType"
int(10)
string(4) "root"
string(4) "root"
string(6) "public"
string(6) "system"
NULL
NULL
string(11) "about:blank"
int(0)
int(0)
int(0)
string(16) "Dom\DocumentType"
int(10)
string(4) "root"
string(4) "root"
string(6) "public"
string(6) "system"
NULL
NULL
string(11) "about:blank"
int(0)
int(0)
int(0)
string(16) "Dom\DocumentType"
int(10)
string(4) "root"
string(4) "root"
string(6) "public"
string(6) "system"
NULL
NULL
string(11) "about:blank"
int(0)
int(0)
int(0)
NULL
string(0) ""
NULL
bool(true)
bool(false)
string(1) "e"
string(0) ""
string(1) "n"
string(8) "notation"
bool(true)
bool(false)
string(1) "e"
NULL
DOMException: Invalid State Error
DOMException: Invalid State Error
DOMException: Invalid State Error
DOMException: Invalid State Error
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_element_traversal_entity() {
    super::assert_php(
        r#"<?php
// requires: dom
$doc = new DOMDocument();
$doc->loadXML('<!DOCTYPE root [<!ENTITY word "hello">]><root>&word;<child/></root>');
var_dump($doc->getElementsByTagName('child')->length);
"#,
        b"int(1)\n",
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_html_encoding_prescan() {
    super::assert_php(
        r#"<?php
foreach ([
    '<meta charset=windows-1252>',
    '<MeTa ChArSeT=" windows-1252 ">',
    '<meta content="text/html; charset=windows-1252" http-equiv=content-type>',
    '<meta content="text/html; charset=windows-1252">',
    '<!-- <meta charset=windows-1252> -->',
    '<p title="<meta charset=windows-1252>">',
    '<meta charset=invalid><meta charset=windows-1252>',
    '<meta charset=windows-1252 charset=utf-8>',
    '<meta charset=windows-1252 content="charset=utf-8">',
    str_repeat(' ', 990) . '<meta charset=windows-1252>',
    '<meta charset=windows&#45;1252>',
    str_repeat(' ', 1000) . '<meta charset=windows-1252>',
    str_repeat(' ', 1024) . '<meta charset=windows-1252>',
] as $prefix) {
    $doc = Dom\HTMLDocument::createFromString($prefix . "<p>\x80</p>", LIBXML_NOERROR);
    var_dump($doc->charset, $doc->getElementsByTagName('p')->item(0)->textContent);
}
"#,
        r#"string(12) "windows-1252"
string(3) "€"
string(12) "windows-1252"
string(3) "€"
string(12) "windows-1252"
string(3) "€"
string(5) "UTF-8"
string(3) "�"
string(5) "UTF-8"
string(3) "�"
string(5) "UTF-8"
string(0) ""
string(5) "UTF-8"
string(3) "�"
string(12) "windows-1252"
string(3) "€"
string(12) "windows-1252"
string(3) "€"
string(12) "windows-1252"
string(3) "€"
string(5) "UTF-8"
string(3) "�"
string(5) "UTF-8"
string(3) "�"
string(5) "UTF-8"
string(3) "�"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_html_fragment_mutation() {
    super::assert_php(
        r#"<?php
$doc = Dom\HTMLDocument::createFromString('<div><i>old</i></div><table></table><style></style>', LIBXML_NOERROR);
$div = $doc->getElementsByTagName('div')->item(0);
$old = $div->firstChild;
$div->innerHTML = '<p>one<br>two &nbsp;</p>';
var_dump($div->innerHTML, $old->outerHTML, $old->parentNode);
$paragraph = $div->firstChild;
$paragraph->outerHTML = '<b>one</b><i>two</i>';
var_dump($div->innerHTML, $paragraph->outerHTML, $paragraph->parentNode);
$doc->getElementsByTagName('table')->item(0)->innerHTML = '<tr><td>cell';
$doc->getElementsByTagName('style')->item(0)->innerHTML = '<p>literal</p>';
var_dump($doc->body->innerHTML, $doc->head->innerHTML);
$div->firstChild->outerHTML = '';
var_dump($div->innerHTML);
try {
    $doc->documentElement->outerHTML = '<html></html>';
} catch (DOMException $e) {
    var_dump($e->getCode(), $e->getMessage());
}

$xml = Dom\XMLDocument::createEmpty();
$root = $xml->appendChild($xml->createElement('root'));
$root->setAttributeNS('http://www.w3.org/2000/xmlns/', 'xmlns:p', 'urn:p');
$root->insertAdjacentHTML(Dom\AdjacentPosition::AfterBegin, '<p:child/>');
echo $xml->saveXML(), "\n";

$fragment = $xml->createDocumentFragment();
$anchor = $fragment->appendChild($xml->createElement('anchor'));
$anchor->insertAdjacentHTML(Dom\AdjacentPosition::BeforeBegin, '<sibling/>');
echo $xml->saveXML($fragment), "\n";
"#,
        r#"string(24) "<p>one<br>two &nbsp;</p>"
string(10) "<i>old</i>"
NULL
string(20) "<b>one</b><i>two</i>"
string(24) "<p>one<br>two &nbsp;</p>"
NULL
string(112) "<div><b>one</b><i>two</i></div><table><tbody><tr><td>cell</td></tr></tbody></table><style><p>literal</p></style>"
string(0) ""
string(10) "<i>two</i>"
int(13)
string(26) "Invalid Modification Error"
<?xml version="1.0" encoding="UTF-8"?>
<root xmlns:p="urn:p"><p:child/></root>
<sibling xmlns="http://www.w3.org/1999/xhtml"></sibling><anchor/>
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_html_implementation() {
    super::assert_php(
        r#"<?php
$implementation = Dom\HTMLDocument::createEmpty()->implementation;
foreach ([null, '', "é & <title>\r\n", '</title><p>literal</p>', "a\0b"] as $title) {
    try {
        $doc = $implementation->createHTMLDocument($title);
        var_dump($doc->saveHTML(), $doc->head->namespaceURI, $doc->charset);
    } catch (ValueError $e) {
        echo $e->getMessage(), "\n";
    }
}
"#,
        b"string(54) \"<!DOCTYPE html><html><head></head><body></body></html>\"\nstring(28) \"http://www.w3.org/1999/xhtml\"\nstring(5) \"UTF-8\"\nstring(69) \"<!DOCTYPE html><html><head><title></title></head><body></body></html>\"\nstring(28) \"http://www.w3.org/1999/xhtml\"\nstring(5) \"UTF-8\"\nstring(93) \"<!DOCTYPE html><html><head><title>\xc3\xa9 &amp; &lt;title&gt;\r\n</title></head><body></body></html>\"\nstring(28) \"http://www.w3.org/1999/xhtml\"\nstring(5) \"UTF-8\"\nstring(109) \"<!DOCTYPE html><html><head><title>&lt;/title&gt;&lt;p&gt;literal&lt;/p&gt;</title></head><body></body></html>\"\nstring(28) \"http://www.w3.org/1999/xhtml\"\nstring(5) \"UTF-8\"\nDom\\Implementation::createHTMLDocument(): Argument #1 ($title) must not contain any null bytes\n",
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_html_no_implied() {
    super::assert_php(
        r#"<?php
foreach ([
    '', 'plain text', '<p>one</p><strong>two</strong>',
    '<title>x</title><p>one</p>',
    '<!--before--><head><title>x</title></head><p>one</p>',
    '<html><body>one</body></html><!--after-->',
    '<!--before--><body><head><html>one</html></head></body><!--after-->',
    '<script>"<body>"</script><p>one</p>',
] as $source) {
    $doc = Dom\HTMLDocument::createFromString($source, LIBXML_HTML_NOIMPLIED | LIBXML_NOERROR);
    var_dump($doc->saveHTML(), $doc->documentElement?->namespaceURI);
}
"#,
        r#"string(0) ""
NULL
string(10) "plain text"
NULL
string(30) "<p>one</p><strong>two</strong>"
string(28) "http://www.w3.org/1999/xhtml"
string(26) "<title>x</title><p>one</p>"
string(28) "http://www.w3.org/1999/xhtml"
string(52) "<!--before--><head><title>x</title></head><p>one</p>"
string(28) "http://www.w3.org/1999/xhtml"
string(41) "<html><body>one</body></html><!--after-->"
string(28) "http://www.w3.org/1999/xhtml"
string(41) "<!--before--><body>one</body><!--after-->"
string(28) "http://www.w3.org/1999/xhtml"
string(35) "<script>"<body>"</script><p>one</p>"
string(28) "http://www.w3.org/1999/xhtml"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_html_save_xml_nodes() {
    super::assert_php(
        r##"<?php
$doc = Dom\HTMLDocument::createFromString('<!DOCTYPE html SYSTEM "example"><p>hi</p>', LIBXML_NOERROR);
$doc->body->append($doc->createProcessingInstruction('empty', ''));
$doc->body->append($doc->createProcessingInstruction('test', 'a & b'));
$xml = Dom\XMLDocument::createEmpty();
$doc->body->append($doc->importNode($xml->createCDATASection("a < b")));
echo $doc->saveXML(), "\n";
echo $doc->saveXML($doc->body), "\n";

$doc = Dom\HTMLDocument::createFromString(
    '<svg><foreignObject><p>x</p></foreignObject><g/></svg><math><mi>x</mi></math>',
    LIBXML_NOERROR,
);
echo $doc->saveXML(), "\n";
echo $doc->saveXML($doc->getElementsByTagName('svg')->item(0)), "\n";

$doc = Dom\HTMLDocument::createFromString(
    '<svg><use xlink:href="#a" xml:lang="en"/></svg>',
    LIBXML_NOERROR,
);
$node = $doc->createElementNS('urn:x', 'x:test');
$node->setAttributeNS('urn:y', 'y:a', 'v');
$node->append($doc->createElementNS('urn:x', 'x:child'));
$doc->body->append($node, $doc->createElementNS('urn:x', 'x:sibling'));
echo $doc->saveXML(), "\n";
echo $doc->saveXML($node), "\n";

$doc = Dom\HTMLDocument::createEmpty();
$node = $doc->appendChild($doc->createElement('x'));
$node->setAttributeNS('urn:a', 'a', 'one');
$node->setAttributeNS('urn:a', 'b', 'two');
$node->setAttributeNS('urn:b', 'ns1:c', 'three');
echo $doc->saveXML(), "\n";

$doc = Dom\HTMLDocument::createEmpty();
$outer = $doc->appendChild($doc->createElementNS('urn:shared', 'z:outer'));
$inner = $outer->appendChild($doc->createElementNS('urn:shared', 'a:inner'));
$inner->setAttributeNS('urn:shared', 'first', 'nearest');
$inner->setAttributeNS('urn:shared', 'z:second', 'preferred');
$outer->setAttributeNS('urn:shared', 'third', 'outer');
echo $doc->saveXML(), "\n";

$doc = Dom\HTMLDocument::createFromString('<p>é λ 😀</p>', LIBXML_NOERROR);
foreach (['UTF-16LE', 'UTF-16BE'] as $encoding) {
    $doc->charset = $encoding;
    echo bin2hex($doc->saveXML()), "\n";
    echo bin2hex($doc->saveXML($doc->body)), "\n";
}

foreach (['windows-1251' => 'Привет', 'windows-1252' => 'café €'] as $encoding => $text) {
    $doc = Dom\HTMLDocument::createFromString("<p>$text</p>", LIBXML_NOERROR);
    $doc->charset = $encoding;
    echo bin2hex($doc->saveXML()), "\n";
    echo bin2hex($doc->saveXML($doc->body)), "\n";
}

foreach (['ISO-8859-2' => 'Łódź', 'ISO-8859-15' => 'café €', 'KOI8-R' => 'Привет', 'IBM866' => 'Привет'] as $encoding => $text) {
    $doc = Dom\HTMLDocument::createFromString("<p>$text</p>", LIBXML_NOERROR);
    $doc->charset = $encoding;
    echo bin2hex($doc->saveXML()), "\n";
    echo bin2hex($doc->saveXML($doc->body)), "\n";
}

$xml = Dom\XMLDocument::createFromString('<root><div><b/></div><p>x<b><i/></b></p><!--end--></root>');
$xml->formatOutput = true;
echo $xml->saveXML(), "\n";
echo $xml->saveXML($xml->documentElement->firstElementChild), "\n";

$xml = Dom\XMLDocument::createFromString('<x xmlns:p="urn:x" p:a="v&amp;b" b="&#9;&#10;&#13;&lt;&gt;&quot;"/>');
$element = $xml->documentElement;
var_dump($xml->saveXML($element->getAttributeNodeNS('urn:x', 'a')));
var_dump($xml->saveXML($element->getAttributeNode('b')));
$attr = $xml->createAttributeNS('urn:detached', 'p:detached');
$attr->value = 'x & y';
var_dump($xml->saveXML($attr));

$doc = Dom\HTMLDocument::createEmpty();
$node = $doc->appendChild($doc->createElement('x'));
$node->setAttribute('a', '1');
$node->setAttributeNS('urn:p', 'p:early', '2');
$node->setAttributeNS('http://www.w3.org/2000/xmlns/', 'xmlns:p', 'urn:p');
$node->setAttributeNS('urn:p', 'p:late', '3');
echo $doc->saveXML(), "\n";

foreach (['http://www.w3.org/1999/xhtml', 'urn:conflict', ''] as $uri) {
    $doc = Dom\HTMLDocument::createEmpty();
    $node = $doc->appendChild($doc->createElement('x'));
    $node->setAttribute('before', '1');
    $node->setAttributeNS('http://www.w3.org/2000/xmlns/', 'xmlns', $uri);
    $node->setAttribute('after', '2');
    $node->append($doc->createElement('y'));
    echo $doc->saveXML(), "\n";
}
"##,
        r##"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<!DOCTYPE html SYSTEM "example">
<html xmlns="http://www.w3.org/1999/xhtml"><head></head><body><p>hi</p><?empty ?><?test a & b?><![CDATA[a < b]]></body></html>
<body xmlns="http://www.w3.org/1999/xhtml"><p>hi</p><?empty ?><?test a & b?><![CDATA[a < b]]></body>
<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<html xmlns="http://www.w3.org/1999/xhtml"><head></head><body><svg xmlns="http://www.w3.org/2000/svg"><foreignObject><p xmlns="http://www.w3.org/1999/xhtml">x</p></foreignObject><g/></svg><math xmlns="http://www.w3.org/1998/Math/MathML"><mi>x</mi></math></body></html>
<svg xmlns="http://www.w3.org/2000/svg"><foreignObject><p xmlns="http://www.w3.org/1999/xhtml">x</p></foreignObject><g/></svg>
<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<html xmlns="http://www.w3.org/1999/xhtml"><head></head><body><svg xmlns="http://www.w3.org/2000/svg"><use xmlns:xlink="http://www.w3.org/1999/xlink" xlink:href="#a" xml:lang="en"/></svg><x:test xmlns:x="urn:x" xmlns:y="urn:y" y:a="v"><x:child/></x:test><x:sibling xmlns:x="urn:x"/></body></html>
<x:test xmlns:x="urn:x" xmlns:y="urn:y" y:a="v"><x:child/></x:test>
<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<x xmlns="http://www.w3.org/1999/xhtml" xmlns:ns1="urn:a" ns1:a="one" ns1:b="two" xmlns:ns2="urn:b" ns2:c="three"></x>
<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<z:outer xmlns:z="urn:shared" z:third="outer"><z:inner z:first="nearest" z:second="preferred"/></z:outer>
3c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022005500540046002d00310036004c004500220020007300740061006e00640061006c006f006e0065003d00220079006500730022003f003e000a003c00680074006d006c00200078006d006c006e0073003d00220068007400740070003a002f002f007700770077002e00770033002e006f00720067002f0031003900390039002f007800680074006d006c0022003e003c0068006500610064003e003c002f0068006500610064003e003c0062006f00640079003e003c0070003e00e9002000bb0320003dd800de3c002f0070003e003c002f0062006f00640079003e003c002f00680074006d006c003e00
3c0062006f0064007900200078006d006c006e0073003d00220068007400740070003a002f002f007700770077002e00770033002e006f00720067002f0031003900390039002f007800680074006d006c0022003e003c0070003e00e9002000bb0320003dd800de3c002f0070003e003c002f0062006f00640079003e00
003c003f0078006d006c002000760065007200730069006f006e003d00220031002e0030002200200065006e0063006f00640069006e0067003d0022005500540046002d003100360042004500220020007300740061006e00640061006c006f006e0065003d00220079006500730022003f003e000a003c00680074006d006c00200078006d006c006e0073003d00220068007400740070003a002f002f007700770077002e00770033002e006f00720067002f0031003900390039002f007800680074006d006c0022003e003c0068006500610064003e003c002f0068006500610064003e003c0062006f00640079003e003c0070003e00e9002003bb0020d83dde00003c002f0070003e003c002f0062006f00640079003e003c002f00680074006d006c003e
003c0062006f0064007900200078006d006c006e0073003d00220068007400740070003a002f002f007700770077002e00770033002e006f00720067002f0031003900390039002f007800680074006d006c0022003e003c0070003e00e9002003bb0020d83dde00003c002f0070003e003c002f0062006f00640079003e
3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2277696e646f77732d3132353122207374616e64616c6f6e653d22796573223f3e0a3c68746d6c20786d6c6e733d22687474703a2f2f7777772e77332e6f72672f313939392f7868746d6c223e3c686561643e3c2f686561643e3c626f64793e3c703ecff0e8e2e5f23c2f703e3c2f626f64793e3c2f68746d6c3e
3c626f647920786d6c6e733d22687474703a2f2f7777772e77332e6f72672f313939392f7868746d6c223e3c703ecff0e8e2e5f23c2f703e3c2f626f64793e
3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2277696e646f77732d3132353222207374616e64616c6f6e653d22796573223f3e0a3c68746d6c20786d6c6e733d22687474703a2f2f7777772e77332e6f72672f313939392f7868746d6c223e3c686561643e3c2f686561643e3c626f64793e3c703e636166e920803c2f703e3c2f626f64793e3c2f68746d6c3e
3c626f647920786d6c6e733d22687474703a2f2f7777772e77332e6f72672f313939392f7868746d6c223e3c703e636166e920803c2f703e3c2f626f64793e
3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d3222207374616e64616c6f6e653d22796573223f3e0a3c68746d6c20786d6c6e733d22687474703a2f2f7777772e77332e6f72672f313939392f7868746d6c223e3c686561643e3c2f686561643e3c626f64793e3c703ea3f364bc3c2f703e3c2f626f64793e3c2f68746d6c3e
3c626f647920786d6c6e733d22687474703a2f2f7777772e77332e6f72672f313939392f7868746d6c223e3c703ea3f364bc3c2f703e3c2f626f64793e
3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249534f2d383835392d313522207374616e64616c6f6e653d22796573223f3e0a3c68746d6c20786d6c6e733d22687474703a2f2f7777772e77332e6f72672f313939392f7868746d6c223e3c686561643e3c2f686561643e3c626f64793e3c703e636166e920a43c2f703e3c2f626f64793e3c2f68746d6c3e
3c626f647920786d6c6e733d22687474703a2f2f7777772e77332e6f72672f313939392f7868746d6c223e3c703e636166e920a43c2f703e3c2f626f64793e
3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d224b4f49382d5222207374616e64616c6f6e653d22796573223f3e0a3c68746d6c20786d6c6e733d22687474703a2f2f7777772e77332e6f72672f313939392f7868746d6c223e3c686561643e3c2f686561643e3c626f64793e3c703ef0d2c9d7c5d43c2f703e3c2f626f64793e3c2f68746d6c3e
3c626f647920786d6c6e733d22687474703a2f2f7777772e77332e6f72672f313939392f7868746d6c223e3c703ef0d2c9d7c5d43c2f703e3c2f626f64793e
3c3f786d6c2076657273696f6e3d22312e302220656e636f64696e673d2249424d38363622207374616e64616c6f6e653d22796573223f3e0a3c68746d6c20786d6c6e733d22687474703a2f2f7777772e77332e6f72672f313939392f7868746d6c223e3c686561643e3c2f686561643e3c626f64793e3c703e8fe0a8a2a5e23c2f703e3c2f626f64793e3c2f68746d6c3e
3c626f647920786d6c6e733d22687474703a2f2f7777772e77332e6f72672f313939392f7868746d6c223e3c703e8fe0a8a2a5e23c2f703e3c2f626f64793e
<?xml version="1.0" encoding="UTF-8"?>
<root>
  <div>
    <b/>
  </div>
  <p>x<b><i/></b></p>
  <!--end-->
</root>
<div>
  <b/>
</div>
string(13) "p:a="v&amp;b""
string(32) "b="&#9;&#10;&#13;&lt;&gt;&quot;""
string(22) "p:detached="x &amp; y""
<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<x xmlns="http://www.w3.org/1999/xhtml" a="1" p:early="2" xmlns:p="urn:p" p:late="3"></x>
<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<x before="1" xmlns="http://www.w3.org/1999/xhtml" after="2"><y></y></x>
<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<x xmlns="http://www.w3.org/1999/xhtml" before="1" after="2"><y></y></x>
<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<x xmlns="http://www.w3.org/1999/xhtml" before="1" after="2"><y></y></x>
"##.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_html_serialization() {
    super::assert_php(
        r#"<?php
$doc = Dom\HTMLDocument::createFromString(
    '<!DOCTYPE html><p title="&quot; &lt; &gt; &amp; &nbsp;">é &amp; &lt; &gt; &nbsp;</p>' .
    '<script>if (a < b && c > d) {}</script><br>',
    LIBXML_NOERROR,
);
$p = $doc->getElementsByTagName('p')->item(0);
var_dump($doc->saveHTML(), $doc->saveHTML($p));
$foreign = $p->appendChild($doc->createElementNS('urn:example', 'x:br'));
$foreign->textContent = 'λ';
$doc->charset = 'windows-1252';
var_dump(bin2hex($doc->saveHTML($p)));

var_dump($p->innerHTML, $p->outerHTML);
$br = $doc->getElementsByTagName('br')->item(0);
$br->appendChild($doc->createTextNode('hidden'));
var_dump($br->innerHTML, $br->outerHTML);
"#,
        r#"string(161) "<!DOCTYPE html><html><head></head><body><p title="&quot; < > &amp; &nbsp;">é &amp; &lt; &gt; &nbsp;</p><script>if (a < b && c > d) {}</script><br></body></html>"
string(64) "<p title="&quot; < > &amp; &nbsp;">é &amp; &lt; &gt; &nbsp;</p>"
string(154) "3c70207469746c653d222671756f743b203c203e2026616d703b20266e6273703b223ee92026616d703b20266c743b202667743b20266e6273703b3c783a62723e3f3c2f783a62723e3c2f703e"
string(40) "é &amp; &lt; &gt; &nbsp;<x:br>λ</x:br>"
string(79) "<p title="&quot; < > &amp; &nbsp;">é &amp; &lt; &gt; &nbsp;<x:br>λ</x:br></p>"
string(0) ""
string(4) "<br>"
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_live_attribute_children() {
    super::assert_php(
        r#"<?php
// requires: dom
$doc = new DOMDocument();
$doc->loadXML('<!DOCTYPE root [<!ENTITY e "X">]><root a="left&e;right"/>');
$element = $doc->documentElement;
$attribute = $element->getAttributeNode('a');
$last = $attribute->lastChild;
$element->setAttribute('a', 'new');
var_dump($last->parentNode, $last->textContent, $attribute->value);

$doc->loadXML('<!DOCTYPE root [<!ENTITY e "X">]><root a="left&e;right"/>');
$element = $doc->documentElement;
$last = $element->getAttributeNode('a')->lastChild;
var_dump($element->removeAttribute('a'), $last->parentNode, $last->textContent);
"#,
        b"NULL\nstring(5) \"right\"\nstring(3) \"new\"\nbool(true)\nNULL\nstring(5) \"right\"\n",
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_modern_attribute_lookup() {
    super::assert_php(
        r#"<?php
$doc = Dom\XMLDocument::createFromString(
    '<el xmlns="http://www.w3.org/1999/xhtml" xmlns:p="urn:test" MiXeD="case" p:key="value"/>'
);
$element = $doc->documentElement;
foreach (['MiXeD', 'mixed', 'p:key', 'key', "p:key\0ignored"] as $name) {
    var_dump(
        $element->getAttribute($name),
        $element->hasAttribute($name),
        $element->getAttributeNode($name)?->nodeName
    );
}
$element->removeAttribute('mixed');
var_dump($element->hasAttribute('MiXeD'));
$element->removeAttribute('MiXeD');
var_dump($element->hasAttribute('MiXeD'));
"#,
        r#"string(4) "case"
bool(true)
string(5) "MiXeD"
NULL
bool(false)
NULL
string(5) "value"
bool(true)
string(5) "p:key"
NULL
bool(false)
NULL
string(5) "value"
bool(true)
string(5) "p:key"
bool(true)
bool(false)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_modern_html5_parser() {
    super::assert_php(
        r#"<?php
$html = '<!doctype html><title>Page</title><p>before<table>foster<tr><td>cell</td></tr></table>'
    . '<svg xml:lang="en"><a xlink:href="a&amp;b"/></svg>';
foreach ([0, Dom\HTML_NO_DEFAULT_NS] as $flags) {
    $doc = Dom\HTMLDocument::createFromString($html, LIBXML_NOERROR | $flags);
    var_dump($doc->doctype->name, $doc->documentElement->namespaceURI);
    var_dump($doc->head?->firstChild?->textContent, $doc->body?->textContent);
    $svg = $doc->getElementsByTagName('svg')->item(0);
    var_dump($svg->namespaceURI);
    $attr = $svg->getAttributeNode('xml:lang');
    var_dump($attr->name, $attr->namespaceURI, $attr->value);
    $attr = $svg->firstChild->getAttributeNode('xlink:href');
    var_dump($attr->name, $attr->namespaceURI, $attr->value);
}
"#,
        r#"string(4) "html"
string(28) "http://www.w3.org/1999/xhtml"
string(4) "Page"
string(16) "beforefostercell"
string(26) "http://www.w3.org/2000/svg"
string(8) "xml:lang"
string(36) "http://www.w3.org/XML/1998/namespace"
string(2) "en"
string(10) "xlink:href"
string(28) "http://www.w3.org/1999/xlink"
string(3) "a&b"
string(4) "html"
NULL
NULL
NULL
NULL
string(8) "xml:lang"
string(36) "http://www.w3.org/XML/1998/namespace"
string(2) "en"
string(10) "xlink:href"
string(28) "http://www.w3.org/1999/xlink"
string(3) "a&b"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_normalize_live_text() {
    super::assert_php(
        r#"<?php
// requires: dom
$doc = Dom\XMLDocument::createFromString('<root/>');
$element = $doc->documentElement;
$first = $element->appendChild($doc->createTextNode('first'));
$second = $element->appendChild($doc->createTextNode('second'));
$element->normalize();
var_dump($element->childNodes->length, $first->data, $second->data, $second->parentNode);
"#,
        b"int(1)\nstring(11) \"firstsecond\"\nstring(6) \"second\"\nNULL\n",
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_predefined_entity_release() {
    super::assert_php(
        r#"<?php
// requires: dom
foreach (['amp', 'lt', 'gt', 'quot', 'apos'] as $name) {
    for ($i = 0; $i < 3; $i++) {
        $ref = new DOMEntityReference($name);
        echo $ref->nodeName, ': ', $ref->textContent, "\n";
        var_dump($ref);
        unset($ref);
    }
}

$doc = new DOMDocument();
$doc->loadXML('<!DOCTYPE root [<!ENTITY shared "value">]><root/>');
$first = $doc->createEntityReference('shared');
$second = $doc->createEntityReference('shared');
echo $first->textContent, "\n";
unset($first);
echo $second->textContent, "\n";
$doc->documentElement->appendChild($second);
echo $doc->documentElement->textContent, "\n";
"#,
        b"amp: \nobject(DOMEntityReference)#1 (17) {\n  [\"nodeName\"]=>\n  string(3) \"amp\"\n  [\"nodeValue\"]=>\n  NULL\n  [\"nodeType\"]=>\n  int(5)\n  [\"parentNode\"]=>\n  NULL\n  [\"parentElement\"]=>\n  NULL\n  [\"childNodes\"]=>\n  string(22) \"(object value omitted)\"\n  [\"firstChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"lastChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"previousSibling\"]=>\n  NULL\n  [\"nextSibling\"]=>\n  NULL\n  [\"attributes\"]=>\n  NULL\n  [\"isConnected\"]=>\n  bool(false)\n  [\"namespaceURI\"]=>\n  NULL\n  [\"prefix\"]=>\n  string(0) \"\"\n  [\"localName\"]=>\n  NULL\n  [\"baseURI\"]=>\n  NULL\n  [\"textContent\"]=>\n  string(0) \"\"\n}\namp: \nobject(DOMEntityReference)#1 (17) {\n  [\"nodeName\"]=>\n  string(3) \"amp\"\n  [\"nodeValue\"]=>\n  NULL\n  [\"nodeType\"]=>\n  int(5)\n  [\"parentNode\"]=>\n  NULL\n  [\"parentElement\"]=>\n  NULL\n  [\"childNodes\"]=>\n  string(22) \"(object value omitted)\"\n  [\"firstChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"lastChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"previousSibling\"]=>\n  NULL\n  [\"nextSibling\"]=>\n  NULL\n  [\"attributes\"]=>\n  NULL\n  [\"isConnected\"]=>\n  bool(false)\n  [\"namespaceURI\"]=>\n  NULL\n  [\"prefix\"]=>\n  string(0) \"\"\n  [\"localName\"]=>\n  NULL\n  [\"baseURI\"]=>\n  NULL\n  [\"textContent\"]=>\n  string(0) \"\"\n}\namp: \nobject(DOMEntityReference)#1 (17) {\n  [\"nodeName\"]=>\n  string(3) \"amp\"\n  [\"nodeValue\"]=>\n  NULL\n  [\"nodeType\"]=>\n  int(5)\n  [\"parentNode\"]=>\n  NULL\n  [\"parentElement\"]=>\n  NULL\n  [\"childNodes\"]=>\n  string(22) \"(object value omitted)\"\n  [\"firstChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"lastChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"previousSibling\"]=>\n  NULL\n  [\"nextSibling\"]=>\n  NULL\n  [\"attributes\"]=>\n  NULL\n  [\"isConnected\"]=>\n  bool(false)\n  [\"namespaceURI\"]=>\n  NULL\n  [\"prefix\"]=>\n  string(0) \"\"\n  [\"localName\"]=>\n  NULL\n  [\"baseURI\"]=>\n  NULL\n  [\"textContent\"]=>\n  string(0) \"\"\n}\nlt: \nobject(DOMEntityReference)#1 (17) {\n  [\"nodeName\"]=>\n  string(2) \"lt\"\n  [\"nodeValue\"]=>\n  NULL\n  [\"nodeType\"]=>\n  int(5)\n  [\"parentNode\"]=>\n  NULL\n  [\"parentElement\"]=>\n  NULL\n  [\"childNodes\"]=>\n  string(22) \"(object value omitted)\"\n  [\"firstChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"lastChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"previousSibling\"]=>\n  NULL\n  [\"nextSibling\"]=>\n  NULL\n  [\"attributes\"]=>\n  NULL\n  [\"isConnected\"]=>\n  bool(false)\n  [\"namespaceURI\"]=>\n  NULL\n  [\"prefix\"]=>\n  string(0) \"\"\n  [\"localName\"]=>\n  NULL\n  [\"baseURI\"]=>\n  NULL\n  [\"textContent\"]=>\n  string(0) \"\"\n}\nlt: \nobject(DOMEntityReference)#1 (17) {\n  [\"nodeName\"]=>\n  string(2) \"lt\"\n  [\"nodeValue\"]=>\n  NULL\n  [\"nodeType\"]=>\n  int(5)\n  [\"parentNode\"]=>\n  NULL\n  [\"parentElement\"]=>\n  NULL\n  [\"childNodes\"]=>\n  string(22) \"(object value omitted)\"\n  [\"firstChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"lastChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"previousSibling\"]=>\n  NULL\n  [\"nextSibling\"]=>\n  NULL\n  [\"attributes\"]=>\n  NULL\n  [\"isConnected\"]=>\n  bool(false)\n  [\"namespaceURI\"]=>\n  NULL\n  [\"prefix\"]=>\n  string(0) \"\"\n  [\"localName\"]=>\n  NULL\n  [\"baseURI\"]=>\n  NULL\n  [\"textContent\"]=>\n  string(0) \"\"\n}\nlt: \nobject(DOMEntityReference)#1 (17) {\n  [\"nodeName\"]=>\n  string(2) \"lt\"\n  [\"nodeValue\"]=>\n  NULL\n  [\"nodeType\"]=>\n  int(5)\n  [\"parentNode\"]=>\n  NULL\n  [\"parentElement\"]=>\n  NULL\n  [\"childNodes\"]=>\n  string(22) \"(object value omitted)\"\n  [\"firstChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"lastChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"previousSibling\"]=>\n  NULL\n  [\"nextSibling\"]=>\n  NULL\n  [\"attributes\"]=>\n  NULL\n  [\"isConnected\"]=>\n  bool(false)\n  [\"namespaceURI\"]=>\n  NULL\n  [\"prefix\"]=>\n  string(0) \"\"\n  [\"localName\"]=>\n  NULL\n  [\"baseURI\"]=>\n  NULL\n  [\"textContent\"]=>\n  string(0) \"\"\n}\ngt: \nobject(DOMEntityReference)#1 (17) {\n  [\"nodeName\"]=>\n  string(2) \"gt\"\n  [\"nodeValue\"]=>\n  NULL\n  [\"nodeType\"]=>\n  int(5)\n  [\"parentNode\"]=>\n  NULL\n  [\"parentElement\"]=>\n  NULL\n  [\"childNodes\"]=>\n  string(22) \"(object value omitted)\"\n  [\"firstChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"lastChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"previousSibling\"]=>\n  NULL\n  [\"nextSibling\"]=>\n  NULL\n  [\"attributes\"]=>\n  NULL\n  [\"isConnected\"]=>\n  bool(false)\n  [\"namespaceURI\"]=>\n  NULL\n  [\"prefix\"]=>\n  string(0) \"\"\n  [\"localName\"]=>\n  NULL\n  [\"baseURI\"]=>\n  NULL\n  [\"textContent\"]=>\n  string(0) \"\"\n}\ngt: \nobject(DOMEntityReference)#1 (17) {\n  [\"nodeName\"]=>\n  string(2) \"gt\"\n  [\"nodeValue\"]=>\n  NULL\n  [\"nodeType\"]=>\n  int(5)\n  [\"parentNode\"]=>\n  NULL\n  [\"parentElement\"]=>\n  NULL\n  [\"childNodes\"]=>\n  string(22) \"(object value omitted)\"\n  [\"firstChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"lastChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"previousSibling\"]=>\n  NULL\n  [\"nextSibling\"]=>\n  NULL\n  [\"attributes\"]=>\n  NULL\n  [\"isConnected\"]=>\n  bool(false)\n  [\"namespaceURI\"]=>\n  NULL\n  [\"prefix\"]=>\n  string(0) \"\"\n  [\"localName\"]=>\n  NULL\n  [\"baseURI\"]=>\n  NULL\n  [\"textContent\"]=>\n  string(0) \"\"\n}\ngt: \nobject(DOMEntityReference)#1 (17) {\n  [\"nodeName\"]=>\n  string(2) \"gt\"\n  [\"nodeValue\"]=>\n  NULL\n  [\"nodeType\"]=>\n  int(5)\n  [\"parentNode\"]=>\n  NULL\n  [\"parentElement\"]=>\n  NULL\n  [\"childNodes\"]=>\n  string(22) \"(object value omitted)\"\n  [\"firstChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"lastChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"previousSibling\"]=>\n  NULL\n  [\"nextSibling\"]=>\n  NULL\n  [\"attributes\"]=>\n  NULL\n  [\"isConnected\"]=>\n  bool(false)\n  [\"namespaceURI\"]=>\n  NULL\n  [\"prefix\"]=>\n  string(0) \"\"\n  [\"localName\"]=>\n  NULL\n  [\"baseURI\"]=>\n  NULL\n  [\"textContent\"]=>\n  string(0) \"\"\n}\nquot: \nobject(DOMEntityReference)#1 (17) {\n  [\"nodeName\"]=>\n  string(4) \"quot\"\n  [\"nodeValue\"]=>\n  NULL\n  [\"nodeType\"]=>\n  int(5)\n  [\"parentNode\"]=>\n  NULL\n  [\"parentElement\"]=>\n  NULL\n  [\"childNodes\"]=>\n  string(22) \"(object value omitted)\"\n  [\"firstChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"lastChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"previousSibling\"]=>\n  NULL\n  [\"nextSibling\"]=>\n  NULL\n  [\"attributes\"]=>\n  NULL\n  [\"isConnected\"]=>\n  bool(false)\n  [\"namespaceURI\"]=>\n  NULL\n  [\"prefix\"]=>\n  string(0) \"\"\n  [\"localName\"]=>\n  NULL\n  [\"baseURI\"]=>\n  NULL\n  [\"textContent\"]=>\n  string(0) \"\"\n}\nquot: \nobject(DOMEntityReference)#1 (17) {\n  [\"nodeName\"]=>\n  string(4) \"quot\"\n  [\"nodeValue\"]=>\n  NULL\n  [\"nodeType\"]=>\n  int(5)\n  [\"parentNode\"]=>\n  NULL\n  [\"parentElement\"]=>\n  NULL\n  [\"childNodes\"]=>\n  string(22) \"(object value omitted)\"\n  [\"firstChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"lastChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"previousSibling\"]=>\n  NULL\n  [\"nextSibling\"]=>\n  NULL\n  [\"attributes\"]=>\n  NULL\n  [\"isConnected\"]=>\n  bool(false)\n  [\"namespaceURI\"]=>\n  NULL\n  [\"prefix\"]=>\n  string(0) \"\"\n  [\"localName\"]=>\n  NULL\n  [\"baseURI\"]=>\n  NULL\n  [\"textContent\"]=>\n  string(0) \"\"\n}\nquot: \nobject(DOMEntityReference)#1 (17) {\n  [\"nodeName\"]=>\n  string(4) \"quot\"\n  [\"nodeValue\"]=>\n  NULL\n  [\"nodeType\"]=>\n  int(5)\n  [\"parentNode\"]=>\n  NULL\n  [\"parentElement\"]=>\n  NULL\n  [\"childNodes\"]=>\n  string(22) \"(object value omitted)\"\n  [\"firstChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"lastChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"previousSibling\"]=>\n  NULL\n  [\"nextSibling\"]=>\n  NULL\n  [\"attributes\"]=>\n  NULL\n  [\"isConnected\"]=>\n  bool(false)\n  [\"namespaceURI\"]=>\n  NULL\n  [\"prefix\"]=>\n  string(0) \"\"\n  [\"localName\"]=>\n  NULL\n  [\"baseURI\"]=>\n  NULL\n  [\"textContent\"]=>\n  string(0) \"\"\n}\napos: \nobject(DOMEntityReference)#1 (17) {\n  [\"nodeName\"]=>\n  string(4) \"apos\"\n  [\"nodeValue\"]=>\n  NULL\n  [\"nodeType\"]=>\n  int(5)\n  [\"parentNode\"]=>\n  NULL\n  [\"parentElement\"]=>\n  NULL\n  [\"childNodes\"]=>\n  string(22) \"(object value omitted)\"\n  [\"firstChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"lastChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"previousSibling\"]=>\n  NULL\n  [\"nextSibling\"]=>\n  NULL\n  [\"attributes\"]=>\n  NULL\n  [\"isConnected\"]=>\n  bool(false)\n  [\"namespaceURI\"]=>\n  NULL\n  [\"prefix\"]=>\n  string(0) \"\"\n  [\"localName\"]=>\n  NULL\n  [\"baseURI\"]=>\n  NULL\n  [\"textContent\"]=>\n  string(0) \"\"\n}\napos: \nobject(DOMEntityReference)#1 (17) {\n  [\"nodeName\"]=>\n  string(4) \"apos\"\n  [\"nodeValue\"]=>\n  NULL\n  [\"nodeType\"]=>\n  int(5)\n  [\"parentNode\"]=>\n  NULL\n  [\"parentElement\"]=>\n  NULL\n  [\"childNodes\"]=>\n  string(22) \"(object value omitted)\"\n  [\"firstChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"lastChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"previousSibling\"]=>\n  NULL\n  [\"nextSibling\"]=>\n  NULL\n  [\"attributes\"]=>\n  NULL\n  [\"isConnected\"]=>\n  bool(false)\n  [\"namespaceURI\"]=>\n  NULL\n  [\"prefix\"]=>\n  string(0) \"\"\n  [\"localName\"]=>\n  NULL\n  [\"baseURI\"]=>\n  NULL\n  [\"textContent\"]=>\n  string(0) \"\"\n}\napos: \nobject(DOMEntityReference)#1 (17) {\n  [\"nodeName\"]=>\n  string(4) \"apos\"\n  [\"nodeValue\"]=>\n  NULL\n  [\"nodeType\"]=>\n  int(5)\n  [\"parentNode\"]=>\n  NULL\n  [\"parentElement\"]=>\n  NULL\n  [\"childNodes\"]=>\n  string(22) \"(object value omitted)\"\n  [\"firstChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"lastChild\"]=>\n  string(22) \"(object value omitted)\"\n  [\"previousSibling\"]=>\n  NULL\n  [\"nextSibling\"]=>\n  NULL\n  [\"attributes\"]=>\n  NULL\n  [\"isConnected\"]=>\n  bool(false)\n  [\"namespaceURI\"]=>\n  NULL\n  [\"prefix\"]=>\n  string(0) \"\"\n  [\"localName\"]=>\n  NULL\n  [\"baseURI\"]=>\n  NULL\n  [\"textContent\"]=>\n  string(0) \"\"\n}\n\n\n\n",
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_query_selector_all_lists() {
    super::assert_php(
        r#"<?php

$document = Dom\HTMLDocument::createFromString(
    '<!DOCTYPE html><div><p class="a b">one</p><p class="b c">two</p></div>'
);

foreach ([$document, $document->querySelector('div')] as $context) {
    foreach (['.a, .b', '.a, .b, .a.b', 'p, :is(.a, .b)', '.c, .a'] as $selector) {
        $texts = [];
        foreach ($context->querySelectorAll($selector) as $node) {
            $texts[] = $node->textContent;
        }
        echo $selector, ': ', implode(' ', $texts), "\n";
    }
}
"#,
        r#".a, .b: one two
.a, .b, .a.b: one two
p, :is(.a, .b): one two
.c, .a: one two
.a, .b: one two
.a, .b, .a.b: one two
p, :is(.a, .b): one two
.c, .a: one two
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_serialization_overrides() {
    super::assert_php(
        r#"<?php
// requires: dom
class SerializableElement extends DOMElement {
    public function __serialize(): array {
        return ['name' => $this->tagName];
    }

    public function __unserialize(array $data): void {
        parent::__construct($data['name']);
    }
}

try {
    serialize(new DOMElement('element'));
} catch (Exception $e) {
    echo $e->getMessage(), "\n";
}
var_dump(unserialize(serialize(new SerializableElement('element')))->tagName);
"#,
        b"Serialization of 'DOMElement' is not allowed, unless serialization methods are implemented in a subclass\nstring(7) \"element\"\n",
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_template_id_lookup() {
    super::assert_php(
        r#"<?php

$document = Dom\HTMLDocument::createFromString(
    '<!doctype html><div id="host"><p id="first">FIRST</p>'
    . '<template id="tpl"><div id="inner">HELLO</div>'
    . '<template><span id="nested">NESTED</span></template><b id="shared">HIDDEN</b>'
    . '<b id="first">HIDDEN</b>'
    . '</template><p id="shared">VISIBLE</p></div>',
    LIBXML_NOERROR
);
$xpath = new Dom\XPath($document);
foreach (['inner', 'nested', 'first', 'shared'] as $id) {
    var_dump($document->getElementById($id)?->textContent);
    var_dump($xpath->query("id('$id')")->item(0)?->textContent);
}

$template = $document->getElementById('tpl');
var_dump($template->innerHTML);
$template->innerHTML = '<p id="set">WORLD</p>';
var_dump($document->getElementById('set'));
var_dump($xpath->query("id('set')")->length);
var_dump($template->innerHTML);
var_dump($xpath->query("id('shared')")->item(0)?->textContent);
$document->getElementById('host')->innerHTML = '';

$document->body->innerHTML = '<p id="added">ADDED</p>';
var_dump($xpath->query("id('added')")->item(0)?->textContent);
"#,
        r#"NULL
NULL
NULL
NULL
string(5) "FIRST"
string(5) "FIRST"
string(7) "VISIBLE"
string(7) "VISIBLE"
string(128) "<div id="inner">HELLO</div><template><span id="nested">NESTED</span></template><b id="shared">HIDDEN</b><b id="first">HIDDEN</b>"
NULL
int(0)
string(21) "<p id="set">WORLD</p>"
string(7) "VISIBLE"
string(5) "ADDED"
"#.as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_text_content_replacement() {
    super::assert_php(
        r#"<?php
// requires: dom
foreach ([new DOMDocument(), Dom\XMLDocument::createEmpty()] as $doc) {
    $element = $doc->appendChild($doc->createElement('root'));
    $parent = $element->appendChild($doc->createElement('parent'));
    $text = $parent->appendChild($doc->createTextNode('old'));
    unset($parent);
    $element->textContent = '<b>&trade;</b>';
    var_dump($text->parentNode, $text->textContent, $element->textContent, $doc->saveXML($element));
}

$doc = new DOMDocument();
$doc->loadXML('<root><parent xmlns:p="urn:p"><p:child p:attribute="value"/></parent></root>');
$child = $doc->getElementsByTagNameNS('urn:p', 'child')->item(0);
$attribute = $child->getAttributeNodeNS('urn:p', 'attribute');
$doc->documentElement->textContent = '';
var_dump($child->parentNode, $child->namespaceURI, $attribute->namespaceURI, $attribute->value);
"#,
        r#"NULL
string(3) "old"
string(14) "<b>&trade;</b>"
string(43) "<root>&lt;b&gt;&amp;trade;&lt;/b&gt;</root>"
NULL
string(3) "old"
string(14) "<b>&trade;</b>"
string(43) "<root>&lt;b&gt;&amp;trade;&lt;/b&gt;</root>"
NULL
string(5) "urn:p"
string(5) "urn:p"
string(5) "value"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_token_list_live() {
    super::assert_php(
        r#"<?php
// requires: dom
$doc = Dom\XMLDocument::createFromString('<root class="A B C D"/>');
$element = $doc->documentElement;
$list = $element->classList;
var_dump($list === $element->classList);
foreach ($list as $index => $token) {
    var_dump($index, $token);
    $list->remove('A', 'C');
}
$list->value = '0 0 X';
var_dump($list->value, $list->length, isset($list[0]), empty($list[0]));
"#,
        r#"bool(true)
int(0)
string(1) "A"
int(0)
string(1) "B"
int(1)
string(1) "D"
string(5) "0 0 X"
int(2)
bool(true)
bool(true)
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_xml_document_child_serialization() {
    super::assert_php(
        r#"<?php
// requires: dom
$input = '<!--before--><!DOCTYPE root [<!ENTITY name "value">]><root>&name;</root><!--after-->';
$modern = Dom\XMLDocument::createFromString($input);
$legacy = new DOMDocument();
$legacy->loadXML($input);
var_dump($modern->saveXML(), $legacy->saveXML());
"#,
        r#"string(126) "<?xml version="1.0" encoding="UTF-8"?>
<!--before--><!DOCTYPE root [
<!ENTITY name "value">
]>
<root>&name;</root><!--after-->"
string(112) "<?xml version="1.0"?>
<!--before-->
<!DOCTYPE root [
<!ENTITY name "value">
]>
<root>&name;</root>
<!--after-->
"
"#
        .as_bytes(),
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn dom_xpath_callbacks_reentry() {
    super::assert_php(
        r#"<?php
// requires: dom
$doc = new DOMDocument();
$doc->loadXML('<root xmlns:p="urn:p"><p:item>A</p:item><p:item>B</p:item></root>');
$xpath = new DOMXPath($doc);
$xpath->registerNamespace('cb', 'urn:callbacks');
$xpath->registerPhpFunctionNS('urn:callbacks', 'keep', function () use ($xpath) {
    return $xpath->query('/root/p:item')->length === 2;
});
var_dump($xpath->query('/root/p:item[cb:keep() and position() = last()]')->item(0)->textContent);

$xpath->registerPhpFunctionNS('urn:callbacks', 'foreign', function () {
    $foreign = new DOMDocument();
    $foreign->loadXML('<foreign><child>owned</child></foreign>');
    return $foreign->documentElement;
});
$child = $xpath->query('cb:foreign()/child')->item(0);
var_dump($child->ownerDocument->saveXML($child));

$modern = Dom\XMLDocument::createFromString('<root xmlns:p="urn:p"/>');
$xpath = new Dom\XPath($modern);
$xpath->registerNamespace('cb', 'urn:callbacks');
$xpath->registerPhpFunctionNS('urn:callbacks', 'inspect', function ($namespaces) {
    return $namespaces[0]::class . ' ' . $namespaces[0]->nodeName;
});
var_dump($xpath->evaluate('cb:inspect(namespace::*)'));
"#,
        b"string(1) \"B\"\nstring(20) \"<child>owned</child>\"\nstring(26) \"DOMNameSpaceNode xmlns:xml\"\n",
        0,
    );
}

#[test]
fn exception_default_code() {
    super::assert_php(
        r#"<?php
class DefaultCodeException extends Exception {
    protected $code = 'HY000';
}
foreach ([[], ['message'], ['message', 0], ['message', 17]] as $args) {
    $e = new DefaultCodeException(...$args);
    var_dump($e->getCode());
    $e->__construct('again', 0);
    var_dump($e->getCode());
}
"#,
        r#"string(5) "HY000"
string(5) "HY000"
string(5) "HY000"
string(5) "HY000"
string(5) "HY000"
string(5) "HY000"
int(17)
int(17)
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn fiber_generator_finally_resumes_delegate() {
    super::assert_php(
        r#"<?php
// php-src engine test: fibers/gh9916-011.phpt
$gen = (function() {
    $x = new stdClass;
    print "Before yield\n";
    $from = (function () {
        $x = new stdClass;
        print "Before yield 2\n";
        yield;
        print "Before suspend\n";
        Fiber::suspend();
        print "Not executed\n";
        yield;
    })();
    try {
        yield from $from;
    } finally {
        $from->next();
    }
})();

$fiber = new Fiber(function () use ($gen, &$fiber) {
    print "Before current\n";
    $gen->current();
    print "Before next\n";
    $gen->next();
    print "Not executed\n";
});

$fiber->start();
?>
==DONE==
"#,
        b"Before current\nBefore yield\nBefore yield 2\nBefore next\nBefore suspend\n==DONE==\n",
        0,
    );
}

#[test]
fn fiber_nested_generator_cycle() {
    super::assert_php(
        r#"<?php
// php-src engine test: generators/gh15330-006.phpt

class Canary {
    public function __construct(public mixed $value) {}
    public function __destruct() {
        var_dump(__METHOD__);
    }
}

function h() {
    yield 'foo';
    Fiber::suspend();
}

function g() {
    yield from h();
}

function f($canary) {
    var_dump(yield from g());
}

$canary = new Canary(null);

$iterable = f($canary);

$fiber = new Fiber(function () use ($iterable, $canary) {
    var_dump($canary, $iterable->current());
    $iterable->next();
    var_dump("not executed");
});

$canary->value = $fiber;

$fiber->start();

$iterable->current();

$fiber = $iterable = $canary = null;

gc_collect_cycles();

?>
==DONE==
"#,
        r#"object(Canary)#1 (1) {
  ["value"]=>
  object(Fiber)#3 (0) {
  }
}
string(3) "foo"
string(18) "Canary::__destruct"
==DONE==
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn fiber_nested_generator_finally() {
    super::assert_php(
        r#"<?php
// php-src engine test: fibers/gh9916-003.phpt
$gen = (function() {
    $x = new stdClass;
    try {
        yield from (function () {
            $x = new stdClass;
            try {
                print "Before suspend\n";
                Fiber::suspend();
                print "Not executed\n";
                yield;
            } finally {
                print "Finally (inner)\n";
            }
        })();
        print "Not executed\n";
        yield;
    } finally {
        print "Finally\n";
    }
})();
$fiber = new Fiber(function() use ($gen, &$fiber) {
    $gen->current();
    print "Not executed";
});
$fiber->start();
?>
==DONE==
"#,
        b"Before suspend\n==DONE==\nFinally (inner)\nFinally\n",
        0,
    );
}

#[test]
fn fiber_resume_state() {
    super::assert_php(
        super::shared::PHP_SRC_LANG_FIBER_RESUME_STATE,
        r#"start
resumed
thrown
string(5) "first"
string(6) "second"
NULL
string(8) "finished"
outside silence
silence restored
bool(false)
outer resumed
inner resumed
outer restored
main restored
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn filter_filter_input_array_001() {
    super::assert_php(
        r#"<?php
$args = [
    "c" => [
        "flags" => FILTER_NULL_ON_FAILURE,
    ]
];

var_dump(filter_input_array(INPUT_GET, $args, true));
$_GET['c'] = 'assigned by PHP';
var_dump(filter_input_array(INPUT_GET, $args, true));
var_dump(filter_has_var(INPUT_GET, 'c'));
var_dump(filter_var_array($_GET, $args));
?>
"#,
        b"NULL\nNULL\nbool(false)\narray(1) {\n  [\"c\"]=>\n  string(15) \"assigned by PHP\"\n}\n",
        0,
    );
}

#[test]
fn foreach_reference_array_values() {
    super::assert_php(
        r#"<?php
// php-src engine test: foreach/foreach_reference.phpt

$array = ['a', 'b', 'c', 'd'];

foreach ($array as &$a) {
}

var_dump($array);

var_dump(array_values($array));
var_dump($a);

var_dump(array_reverse($array));

?>
"#,
        r#"array(4) {
  [0]=>
  string(1) "a"
  [1]=>
  string(1) "b"
  [2]=>
  string(1) "c"
  [3]=>
  &string(1) "d"
}
array(4) {
  [0]=>
  string(1) "a"
  [1]=>
  string(1) "b"
  [2]=>
  string(1) "c"
  [3]=>
  &string(1) "d"
}
string(1) "d"
array(4) {
  [0]=>
  &string(1) "d"
  [1]=>
  string(1) "c"
  [2]=>
  string(1) "b"
  [3]=>
  string(1) "a"
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn generator_delegate_destructor_exception() {
    super::assert_php(
        r#"<?php
// php-src engine test: generators/gh15275-006.phpt

class It implements \IteratorAggregate
{
    public function getIterator(): \Generator
    {
        yield 'foo';
        echo "baz\n";
        throw new \Exception();
    }

    public function __destruct()
    {
        throw new \Exception();
    }
}

function f() {
    var_dump(new stdClass, yield from new It());
}

$gen = f();

var_dump($gen->current());
$gen->next();

gc_collect_cycles();

?>
==DONE==
"#,
        r#"string(3) "foo"
baz

Fatal error: Uncaught Exception in /case.php:10
Stack trace:
#0 /case.php(20): It->getIterator()
#1 [internal function]: f()
#2 /case.php(26): Generator->next()
#3 {main}

Next Exception in /case.php:15
Stack trace:
#0 /case.php(20): It->__destruct()
#1 [internal function]: f()
#2 /case.php(26): Generator->next()
#3 {main}
  thrown in /case.php on line 15
"#
        .as_bytes(),
        255,
    );
}

#[test]
fn generator_return_destructor_backtrace() {
    super::assert_php(
        r#"<?php
// php-src engine test: generators/gh15851.phpt

class Foo {
    public function __destruct() {
        debug_print_backtrace();
    }
}

function bar() {
    yield from foo();
}

function foo() {
    $foo = new Foo();
    yield;
}

$gen = bar();
foreach ($gen as $dummy);

?>
"#,
        b"#0 /case.php(20): Foo->__destruct()\n#1 /case.php(20): bar()\n",
        0,
    );
}

#[test]
fn generator_shared_delegate_backtrace() {
    super::assert_php(
        r#"<?php
// php-src engine test: generators/backtrace_multi_yield_from.phpt

function gen() {
    yield 1;
    debug_print_backtrace();
    yield 2;
}

function from($gen) {
    yield from $gen;
}

$gen1 = gen();
$gen2 = from($gen1);
$gen3 = from($gen2);
var_dump($gen3->current());
$gen2->next();
var_dump($gen2->current());
$gen2->next();
var_dump($gen2->current());

?>
"#,
        r#"int(1)
#0 /case.php(11): gen()
#1 [internal function]: from(Object(Generator))
#2 /case.php(18): Generator->next()
int(2)
NULL
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn generator_shared_delegate_exception() {
    super::assert_php(
        r#"<?php
// php-src engine test: generators/yield_from_multi_tree_exception.phpt

function from($levels) {
    foreach (range(0, 2 << $levels) as $v) {
        yield $v;
        if ($v == (1 << ($levels - 1)) - 2) {
            throw new Exception();
        }
    }
}

function gen($gen, $level) {
    yield from $gen;
}

$levels = 5;

print "$levels levels\n\n";

$all = array();
$all[] = $gens[0][0] = from($levels);

for ($level = 1; $level < $levels; $level++) {
    for ($i = 0; $i < (1 << $level); $i++) {
        $all[] = $gens[$level][$i] = gen($gens[$level-1][$i >> 1], $level);
    }
}

for ($i = 0; $i < 2; $i++) {
    try {
        foreach ($all as $gen) {
            var_dump($gen->current());
            $gen->next();
            if (!$gen->valid()) {
                break;
            }
        }
    } catch(Exception $e) {
        print "$e\n";
        unset($all[array_search($gen, $all)]);
    }
}
?>
"#,
        r#"5 levels

int(0)
int(1)
int(2)
int(3)
int(4)
int(5)
int(6)
int(7)
int(8)
int(9)
int(10)
int(11)
int(12)
int(13)
int(14)
Exception in /case.php:8
Stack trace:
#0 /case.php(14): from(5)
#1 /case.php(14): gen(Object(Generator), 1)
#2 /case.php(14): gen(Object(Generator), 2)
#3 [internal function]: gen(Object(Generator), 3)
#4 /case.php(34): Generator->next()
#5 {main}
ClosedGeneratorException: Generator yielded from aborted, no return value available in /case.php:14
Stack trace:
#0 [internal function]: gen(Object(Generator), 1)
#1 /case.php(33): Generator->current()
#2 {main}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn match_literal_undefined() {
    super::assert_php(
        r#"<?php
// Undefined match subjects must warn before dispatch, while preserving the
// handler's side effects for labels and arm bodies.
$events = [];
set_error_handler(function ($s, $message) use (&$events) {
    $events[] = [$s, $message];
    $GLOBALS['u'] = 'from-handler';
    return true;
});
$emit = function (string $name, $value) { echo $name, '=', var_export($value, true), "\n"; };

$run = function (string $name, callable $body) use ($emit) {
    try {
        $emit($name, $body());
    } catch (Throwable $e) {
        $emit($name, [get_class($e), $e->getMessage()]);
    }
};

$run('01-two-int', function () { unset($u); return match ($u) { 1 => 'one', 2 => 'two' }; });
$run('02-six-int', function () { unset($u); return match ($u) { 1 => 'one', 2 => 'two', 3 => 'three', 4 => 'four', 5 => 'five', 6 => 'six' }; });
$run('03-two-string', function () { unset($u); return match ($u) { 'a' => 'a', 'b' => 'b' }; });
$run('04-six-string', function () { unset($u); return match ($u) { 'a' => 'a', 'b' => 'b', 'c' => 'c', 'd' => 'd', 'e' => 'e', 'f' => 'f' }; });
$run('05-mixed', function () { unset($u); return match ($u) { 0 => 'zero', 'from-handler' => $GLOBALS['u'], false => 'false', null => 'null', default => 'default' }; });
$run('06-default', function () { unset($u); return match ($u) { default => $GLOBALS['u'] }; });
$run('07-no-default', function () { unset($u); return match ($u) { 'never' => 'never' }; });
$run('08-dynamic', function () { unset($u); $label = 'from-handler'; return match ($u) { $label => $GLOBALS['u'], default => 'default' }; });
$run('09-only-default', function () { unset($u); return match ($u) { default => ['body', $GLOBALS['u']] }; });
$run('10-bool-null', function () { unset($u); return match ($u) { true => 'true', false => 'false', null => ['null', $GLOBALS['u']] }; });

$emit('events', $events);
restore_error_handler();
"#,
        b"01-two-int=array (\n  0 => 'UnhandledMatchError',\n  1 => 'Unhandled match case NULL',\n)\n02-six-int=array (\n  0 => 'UnhandledMatchError',\n  1 => 'Unhandled match case NULL',\n)\n03-two-string=array (\n  0 => 'UnhandledMatchError',\n  1 => 'Unhandled match case NULL',\n)\n04-six-string=array (\n  0 => 'UnhandledMatchError',\n  1 => 'Unhandled match case NULL',\n)\n05-mixed='null'\n06-default='from-handler'\n07-no-default=array (\n  0 => 'UnhandledMatchError',\n  1 => 'Unhandled match case NULL',\n)\n08-dynamic='default'\n09-only-default=array (\n  0 => 'body',\n  1 => 'from-handler',\n)\n10-bool-null=array (\n  0 => 'null',\n  1 => 'from-handler',\n)\nevents=array (\n  0 => \n  array (\n    0 => 2,\n    1 => 'Undefined variable $u',\n  ),\n  1 => \n  array (\n    0 => 2,\n    1 => 'Undefined variable $u',\n  ),\n  2 => \n  array (\n    0 => 2,\n    1 => 'Undefined variable $u',\n  ),\n  3 => \n  array (\n    0 => 2,\n    1 => 'Undefined variable $u',\n  ),\n  4 => \n  array (\n    0 => 2,\n    1 => 'Undefined variable $u',\n  ),\n  5 => \n  array (\n    0 => 2,\n    1 => 'Undefined variable $u',\n  ),\n  6 => \n  array (\n    0 => 2,\n    1 => 'Undefined variable $u',\n  ),\n  7 => \n  array (\n    0 => 2,\n    1 => 'Undefined variable $u',\n  ),\n  8 => \n  array (\n    0 => 2,\n    1 => 'Undefined variable $u',\n  ),\n  9 => \n  array (\n    0 => 2,\n    1 => 'Undefined variable $u',\n  ),\n  10 => \n  array (\n    0 => 2,\n    1 => 'Undefined variable $u',\n  ),\n  11 => \n  array (\n    0 => 2,\n    1 => 'Undefined variable $u',\n  ),\n  12 => \n  array (\n    0 => 2,\n    1 => 'Undefined variable $u',\n  ),\n)\n",
        0,
    );
}

#[test]
fn match_live_subject() {
    super::assert_php(
        super::shared::PHP_SRC_LANG_MATCH_LIVE_SUBJECT,
        b"C2\nB2\n",
        0,
    );
}

#[test]
fn match_subject_lifetime() {
    super::assert_php(
        super::shared::PHP_SRC_LANG_MATCH_SUBJECT_LIFETIME,
        r#"destroy
body
3
body
destroy
4
Undefined variable $missing at 17
miss
Undefined variable $missing at 18
miss
Undefined variable $missing at 19
Undefined variable $missing at 19
Undefined variable $missing at 19
live
Unhandled match case of type int
Unhandled match case of type string
Unhandled match case of type bool
Unhandled match case of type null
Unhandled match case of type stdClass
warning
Unhandled match case of type int
Unhandled match case 42
42 Unhandled match case 42
Unhandled match case of type int
42 Unhandled match case of type int
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn match_subject_matrix() {
    super::assert_php(
        super::shared::PHP_SRC_LANG_MATCH_SUBJECT_MATRIX,
        b"01-live-cv-assignment=array (\n  0 => 'C',\n  1 => 2,\n)\n02-evaluated-subject=array (\n  0 => 'B',\n  1 => 2,\n)\n03-byref-condition=array (\n  0 => 'B',\n  1 => 2,\n)\n04-strict-int-string=array (\n  0 => 'int',\n  1 => 'string',\n)\n05-first-match='first'\n06-multi-label='small'\n07-side-effect-order=array (\n  0 => 'd',\n  1 => \n  array (\n    0 => 1,\n    1 => 2,\n  ),\n)\n08-reference-subject=array (\n  0 => 'reference',\n  1 => 2,\n)\n09-default-only='default'\n10-default-only-undefined='default'\n11-no-default-miss='UnhandledMatchError'\n12-empty-match='UnhandledMatchError'\n13-undefined-true-false-null='null'\n14-two-int-default='default'\n15-switch-loose='int'\n16-switch-fallthrough='ab'\narmD17-destructor-default=true\nD18-temp-destructor='R'\n19-live-condition-throw=array (\n  0 => 'condition',\n  1 => 1,\n)\n20-temp-condition-throw='condition'\n21-arm-throw-finally=array (\n  0 => 'arm',\n  1 => 'finally',\n)\n22-condition-destructor-order=array (\n  0 => 'condition',\n  1 => 'x',\n  2 => 'finally',\n)\n23-arm-ref-mutation=array (\n  0 => 2,\n  1 => 2,\n  2 => 2,\n)\n24-switch-fallthrough-throw-finally=array (\n  0 => 'one',\n  1 => 'two',\n  2 => 'switch',\n  3 => 'finally',\n)\n25-no-match-default='default'\n26-undefined-diagnostic-line=52\nwarnings=3\n",
        0,
    );
}

#[test]
fn nan_cast_dispatch() {
    super::assert_php(
        r#"<?php
// php-src engine test: type_coercion/nan_to_other.phpt
set_error_handler(function ($severity, $message) { echo $message, "\n"; });
$nan = fdiv(0, 0);
var_dump((bool) $nan, (array) $nan);
function castNan($value) {
    var_dump((bool) $value, (array) $value);
}
castNan($nan);
"#,
        r#"unexpected NAN value was coerced to bool
unexpected NAN value was coerced to array
bool(true)
array(1) {
  [0]=>
  float(NAN)
}
unexpected NAN value was coerced to bool
unexpected NAN value was coerced to array
bool(true)
array(1) {
  [0]=>
  float(NAN)
}
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn spl_fixedarray_legacy_wakeup() {
    super::assert_php(
        r#"<?php
$a = new SplFixedArray;
@$a->first = 'one';
@$a->second = 'two';
$a->__wakeup();
var_dump($a->toArray(), isset($a->first), isset($a->second));
$a->__wakeup();
var_dump($a->toArray());
$b = new SplFixedArray(1);
$b[0] = 42;
@$b->extra = 3;
$b->__wakeup();
var_dump($b->toArray(), $b->extra);
"#,
        r#"
Deprecated: Method SplFixedArray::__wakeup() is deprecated since 8.4, this method is obsolete, as serialization hooks are provided by __unserialize() and __serialize() in /case.php on line 5
array(2) {
  [0]=>
  string(3) "one"
  [1]=>
  string(3) "two"
}
bool(false)
bool(false)

Deprecated: Method SplFixedArray::__wakeup() is deprecated since 8.4, this method is obsolete, as serialization hooks are provided by __unserialize() and __serialize() in /case.php on line 7
array(2) {
  [0]=>
  string(3) "one"
  [1]=>
  string(3) "two"
}

Deprecated: Method SplFixedArray::__wakeup() is deprecated since 8.4, this method is obsolete, as serialization hooks are provided by __unserialize() and __serialize() in /case.php on line 12
array(1) {
  [0]=>
  int(42)
}
int(3)
"#.as_bytes(),
        0,
    );
}

#[test]
fn spl_get_children_fiber_exit() {
    super::assert_php(
        r#"<?php

class ReproIterator extends RecursiveArrayIterator {
    public function getChildren(): ?RecursiveArrayIterator {
        try {
            Fiber::suspend();
        } finally {
            echo "finally\n";
        }
    }
}

$fiber = new Fiber(function () {
    $it = new RecursiveIteratorIterator(
        new ReproIterator([[1], [2]]),
        RecursiveIteratorIterator::LEAVES_ONLY,
        RecursiveIteratorIterator::CATCH_GET_CHILD,
    );

    foreach ($it as $_) {}

    echo "Not reached\n";
});

$fiber->start();
unset($fiber);

echo "Done\n";
?>
"#,
        b"finally\nDone\n",
        0,
    );
}

#[test]
fn standard_8514_unserialize_malformed() {
    super::assert_php(
        r#"<?php
class Test {
    public function __unserialize(array $data): void {
        echo "__unserialize: ";
        var_dump($data);
    }

    public function __destruct() {
        echo "__destruct\n";
    }
}

foreach ([
    'empty' => 'O:4:"Test":0:{',
    'nonempty' => 'O:4:"Test":1:{i:0;i:42;',
    'nested' => 'a:1:{i:0;O:4:"Test":0:{',
] as $name => $data) {
    echo "$name: ";
    var_dump(@unserialize($data));
}

echo "valid: ";
var_dump(unserialize('O:4:"Test":1:{i:0;i:42;}'));
?>
"#,
        r#"empty: bool(false)
nonempty: bool(false)
nested: bool(false)
valid: __unserialize: array(1) {
  [0]=>
  int(42)
}
object(Test)#1 (0) {
}
__destruct
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn standard_8514_wakeup_malformed() {
    super::assert_php(
        r#"<?php
class Test {
    public int $value = 0;

    public function __wakeup(): void {
        echo "__wakeup: $this->value\n";
    }

    public function __destruct() {
        echo "__destruct\n";
    }
}

foreach ([
    'empty' => 'O:4:"Test":0:{',
    'nonempty' => 'O:4:"Test":1:{s:5:"value";i:42;',
    'nested' => 'a:1:{i:0;O:4:"Test":0:{',
] as $name => $data) {
    echo "$name: ";
    var_dump(@unserialize($data));
}

echo "valid: ";
var_dump(unserialize('O:4:"Test":1:{s:5:"value";i:42;}'));
?>
"#,
        r#"empty: bool(false)
nonempty: bool(false)
nested: bool(false)
valid: __wakeup: 42
object(Test)#1 (1) {
  ["value"]=>
  int(42)
}
__destruct
"#
        .as_bytes(),
        0,
    );
}

#[test]
fn standard_8514_gh22063() {
    super::assert_php(
        r#"<?php
class SelfRemovingFilter extends php_user_filter {
    public $stream;
    public static ?string $key = null;
    public static ?string $other_key = null;
    public static bool $on_closing_only = false;

    public function filter($in, $out, &$consumed, $closing): int
    {
        while ($bucket = stream_bucket_make_writeable($in)) {
            $consumed += $bucket->datalen;
            stream_bucket_append($out, $bucket);
        }
        if (self::$key !== null && (!self::$on_closing_only || $closing)) {
            $res = $GLOBALS[self::$key];
            $other = self::$other_key !== null ? $GLOBALS[self::$other_key] : null;
            self::$key = null;
            self::$other_key = null;
            var_dump(stream_filter_remove($res));
            if ($other) {
                var_dump(stream_filter_remove($other));
            }
        }
        return PSFS_PASS_ON;
    }
}

stream_filter_register('self-removing', SelfRemovingFilter::class);

echo "write side:\n";
$f = fopen('php://memory', 'r+');
SelfRemovingFilter::$key = 'write_res';
SelfRemovingFilter::$on_closing_only = false;
$GLOBALS['write_res'] = stream_filter_append($f, 'self-removing', STREAM_FILTER_WRITE);
fwrite($f, 'hello');
fwrite($f, ' world');
rewind($f);
echo stream_get_contents($f), "\n";

echo "cross-filter side:\n";
$f = fopen('php://memory', 'r+');
SelfRemovingFilter::$key = 'cross_res';
SelfRemovingFilter::$other_key = 'cross_other';
SelfRemovingFilter::$on_closing_only = false;
$GLOBALS['cross_res'] = stream_filter_append($f, 'self-removing', STREAM_FILTER_WRITE);
$GLOBALS['cross_other'] = stream_filter_append($f, 'string.rot13', STREAM_FILTER_WRITE);
fwrite($f, 'hello world');
rewind($f);
echo stream_get_contents($f), "\n";

echo "read side:\n";
$f = fopen('php://memory', 'r+');
fwrite($f, 'abcdefghij');
rewind($f);
SelfRemovingFilter::$key = 'read_res';
SelfRemovingFilter::$on_closing_only = false;
$GLOBALS['read_res'] = stream_filter_append($f, 'self-removing', STREAM_FILTER_READ);
echo fread($f, 4), '|', fread($f, 6), "\n";

echo "closing-flush side:\n";
$f = fopen('php://memory', 'r+');
SelfRemovingFilter::$key = 'close_res';
SelfRemovingFilter::$on_closing_only = true;
$GLOBALS['close_res'] = stream_filter_append($f, 'self-removing', STREAM_FILTER_WRITE);
var_dump(stream_filter_remove($GLOBALS['close_res']));
?>
"#,
        r#"write side:

Warning: stream_filter_remove(): Cannot remove filter while it is being applied in /case.php on line 19
bool(false)
hello world
cross-filter side:

Warning: stream_filter_remove(): Cannot remove filter while it is being applied in /case.php on line 19
bool(false)

Warning: stream_filter_remove(): Cannot remove filter while it is being applied in /case.php on line 21
bool(false)
uryyb jbeyq
read side:

Warning: stream_filter_remove(): Cannot remove filter while it is being applied in /case.php on line 19
bool(false)
abcd|efghij
closing-flush side:

Warning: stream_filter_remove(): Cannot remove filter while it is being applied in /case.php on line 19
bool(false)
bool(true)
"#.as_bytes(),
        0,
    );
}

#[test]
fn standard_8514_gh22063_wrapper() {
    super::assert_php(
        r#"<?php
class HoldFilter extends php_user_filter {
    private string $buf = '';
    public function filter($in, $out, &$consumed, $closing): int {
        while ($b = stream_bucket_make_writeable($in)) {
            $this->buf .= $b->data;
            $consumed += $b->datalen;
        }
        if ($closing && $this->buf !== '') {
            stream_bucket_append($out, stream_bucket_new($this->stream, $this->buf));
            $this->buf = '';
            return PSFS_PASS_ON;
        }
        return PSFS_FEED_ME;
    }
}
class RemovingWrapper {
    public $context;
    public static bool $armed = false;
    public function stream_open($path, $mode, $options, &$opened) { return true; }
    public function stream_write($data) {
        if (self::$armed) {
            self::$armed = false;
            var_dump(stream_filter_remove($GLOBALS['w']));
        }
        return strlen($data);
    }
}
stream_filter_register('hold', HoldFilter::class);
stream_wrapper_register('rmw', RemovingWrapper::class);
$fp = fopen('rmw://x', 'w');
$GLOBALS['w'] = stream_filter_append($fp, 'hold', STREAM_FILTER_WRITE);
fwrite($fp, 'abc');
RemovingWrapper::$armed = true;
var_dump(stream_filter_remove($GLOBALS['w']));
echo "done\n";
?>
"#,
        r#"
Warning: stream_filter_remove(): Cannot remove filter while it is being applied in /case.php on line 24
bool(false)
bool(true)
done
"#.as_bytes(),
        0,
    );
}

#[test]
fn standard_8514_password_get_info() {
    super::assert_php(
        r#"<?php
//-=-=-=-
// Test Bcrypt
var_dump(password_get_info('$2y$10$MTIzNDU2Nzg5MDEyMzQ1Nej0NmcAWSLR.oP7XOR9HD/vjUuOj100y'));
// Test Bcrypt Cost
var_dump(password_get_info('$2y$11$MTIzNDU2Nzg5MDEyMzQ1Nej0NmcAWSLR.oP7XOR9HD/vjUuOj100y'));
// Test Bcrypt Invalid Length
var_dump(password_get_info('$2y$11$MTIzNDU2Nzg5MDEyMzQ1Nej0NmcAWSLR.oP7XOR9HD/vjUuOj100'));
// Test Non-Bcrypt
var_dump(password_get_info('$1$rasmusle$rISCgZzpwk3UhDidwXvin0'));

// Valid cost boundaries
$suffix = 'MTIzNDU2Nzg5MDEyMzQ1Nej0NmcAWSLR.oP7XOR9HD/vjUuOj100y';
foreach ([4, 31] as $cost) {
	$info = password_get_info('$2y$' . sprintf('%02d', $cost) . '$' . $suffix);
	printf("valid %d: %s, cost %d\n", $cost, $info['algoName'], $info['options']['cost']);
}

// Invalid cost grammar and range
$invalidHashes = [
	'non-digit' => '$2y$a0$' . $suffix,
	'malformed separator' => '$2y$10x' . $suffix,
	'below range' => '$2y$03$' . $suffix,
	'above range' => '$2y$32$' . $suffix,
	'missing separator' => '$2y$' . str_repeat('9', 56),
];
foreach ($invalidHashes as $description => $hash) {
	$info = password_get_info($hash);
	printf("%s: %s, options %d\n", $description, $info['algoName'], count($info['options']));
}

echo "OK!";
?>
"#,
        r#"array(3) {
  ["algo"]=>
  string(2) "2y"
  ["algoName"]=>
  string(6) "bcrypt"
  ["options"]=>
  array(1) {
    ["cost"]=>
    int(10)
  }
}
array(3) {
  ["algo"]=>
  string(2) "2y"
  ["algoName"]=>
  string(6) "bcrypt"
  ["options"]=>
  array(1) {
    ["cost"]=>
    int(11)
  }
}
array(3) {
  ["algo"]=>
  NULL
  ["algoName"]=>
  string(7) "unknown"
  ["options"]=>
  array(0) {
  }
}
array(3) {
  ["algo"]=>
  NULL
  ["algoName"]=>
  string(7) "unknown"
  ["options"]=>
  array(0) {
  }
}
valid 4: bcrypt, cost 4
valid 31: bcrypt, cost 31
non-digit: unknown, options 0
malformed separator: unknown, options 0
below range: unknown, options 0
above range: unknown, options 0
missing separator: unknown, options 0
OK!"#
            .as_bytes(),
        0,
    );
}

#[test]
fn standard_8514_password_needs_rehash() {
    super::assert_php(
        r#"<?php
//-=-=-=-

// Invalid Hash, always rehash
var_dump(password_needs_rehash('', PASSWORD_BCRYPT));
var_dump(password_needs_rehash('', 1));
var_dump(password_needs_rehash('', '2y'));

// Valid, as it's an unknown algorithm
var_dump(password_needs_rehash('', PASSWORD_DEFAULT));
var_dump(password_needs_rehash('', 0));
var_dump(password_needs_rehash('', NULL));

// Valid with cost the same
var_dump(password_needs_rehash('$2y$10$MTIzNDU2Nzg5MDEyMzQ1Nej0NmcAWSLR.oP7XOR9HD/vjUuOj100y', PASSWORD_BCRYPT, array('cost' => 10)));

// Valid with cost the same, additional params
var_dump(password_needs_rehash('$2y$10$MTIzNDU2Nzg5MDEyMzQ1Nej0NmcAWSLR.oP7XOR9HD/vjUuOj100y', PASSWORD_BCRYPT, array('cost' => 10, 'foo' => 3)));

// Invalid, different (lower) cost
var_dump(password_needs_rehash('$2y$10$MTIzNDU2Nzg5MDEyMzQ1Nej0NmcAWSLR.oP7XOR9HD/vjUuOj100y', PASSWORD_BCRYPT, array('cost' => 0)));

// Invalid, different (higher) cost
var_dump(password_needs_rehash('$2y$10$MTIzNDU2Nzg5MDEyMzQ1Nej0NmcAWSLR.oP7XOR9HD/vjUuOj100y', PASSWORD_BCRYPT, array('cost' => 11)));

// Valid with cost the default
$cost = str_pad(PASSWORD_BCRYPT_DEFAULT_COST, 2, '0', STR_PAD_LEFT);
var_dump(password_needs_rehash('$2y$'.$cost.'$MTIzNDU2Nzg5MDEyMzQ1Nej0NmcAWSLR.oP7XOR9HD/vjUuOj100y', PASSWORD_BCRYPT));

// Should Issue Needs Rehash, Since Foo is cast to 0...
var_dump(password_needs_rehash('$2y$10$MTIzNDU2Nzg5MDEyMzQ1Nej0NmcAWSLR.oP7XOR9HD/vjUuOj100y', PASSWORD_BCRYPT, array('cost' => 'foo')));

// Valid cost boundaries
$suffix = 'MTIzNDU2Nzg5MDEyMzQ1Nej0NmcAWSLR.oP7XOR9HD/vjUuOj100y';
$costCases = [
	'valid lower boundary' => ['$2y$04$' . $suffix, 4],
	'valid upper boundary' => ['$2y$31$' . $suffix, 31],
	'non-digit' => ['$2y$a0$' . $suffix, 12],
	'malformed separator' => ['$2y$10x' . $suffix, 10],
	'below range' => ['$2y$03$' . $suffix, 3],
	'above range' => ['$2y$32$' . $suffix, 32],
];
foreach ($costCases as $description => $case) {
	echo $description, ': ';
	var_dump(password_needs_rehash($case[0], PASSWORD_BCRYPT, ['cost' => $case[1]]));
}

// CRYPT_MD5
var_dump(password_needs_rehash(crypt('Example', '$1$'), PASSWORD_DEFAULT));

// CRYPT_SHA512 with 5000
var_dump(password_needs_rehash(crypt('Example', '$6$rounds=5000$aa$'), PASSWORD_DEFAULT));

echo "OK!";
?>
"#,
        r#"bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(true)
bool(false)
bool(false)
bool(true)
bool(true)
bool(false)
bool(true)
valid lower boundary: bool(false)
valid upper boundary: bool(false)
non-digit: bool(true)
malformed separator: bool(true)
below range: bool(true)
above range: bool(true)
bool(true)
bool(true)
OK!"#
            .as_bytes(),
        0,
    );
}

#[test]
fn standard_user_filter_unprocessed_buckets_reentrant() {
    super::assert_php(
        r#"<?php
class reentrant extends php_user_filter {
    public static bool $armed = false;
    public function filter($in, $out, &$consumed, bool $closing): int {
        if (!self::$armed) {
            self::$armed = true;
            $GLOBALS['brigade'] = $in;
            $GLOBALS['bucket'] = stream_bucket_new($this->stream, "refilled");
        }
        return PSFS_PASS_ON;
    }
}
stream_filter_register("reentrant", "reentrant");

set_error_handler(function (int $severity, string $message): bool {
    if (str_contains($message, "Unprocessed filter buckets")) {
        stream_bucket_append($GLOBALS['brigade'], $GLOBALS['bucket']);
        echo "Handled warning\n";
        return true;
    }
    return false;
});

$fp = fopen("php://memory", "w+");
stream_filter_append($fp, "reentrant", STREAM_FILTER_WRITE);
var_dump(fwrite($fp, "input"));
fclose($fp);
?>
"#,
        b"Handled warning\nint(0)\n",
        0,
    );
}

#[test]
fn trait_closure_type_lifetime() {
    super::assert_php(
        super::shared::PHP_SRC_LANG_TRAIT_CLOSURE_TYPE_LIFETIME,
        b"int(1200)\nLeftMapper rejected RightMapper\nRightMapper rejected LeftMapper\n",
        0,
    );
}

#[test]
fn trait_direct_static_member_access() {
    super::assert_php(
        r#"<?php
// php-src engine test: traits/direct_static_member_access.phpt

trait T {
    public static $foo;
    public static function foo() {
        echo "Foo\n";
    }
    public static function __callStatic($name, $args) {
        echo "CallStatic($name)\n";
    }
}

class C {
    use T;
}

function test() {
    T::$foo = 42;
    var_dump(T::$foo);
    T::foo();
    T::bar();
    echo "\n";
}

// Call twice to test cache slot behavior.
test();
test();

C::$foo = 42;
var_dump(C::$foo);
C::foo();
C::bar();

?>
"#,
        r#"
Deprecated: Accessing static trait property T::$foo is deprecated, it should only be accessed on a class using the trait in /case.php on line 19

Deprecated: Accessing static trait property T::$foo is deprecated, it should only be accessed on a class using the trait in /case.php on line 20
int(42)

Deprecated: Calling static trait method T::foo is deprecated, it should only be called on a class using the trait in /case.php on line 21
Foo

Deprecated: Calling static trait method T::bar is deprecated, it should only be called on a class using the trait in /case.php on line 22
CallStatic(bar)


Deprecated: Accessing static trait property T::$foo is deprecated, it should only be accessed on a class using the trait in /case.php on line 19

Deprecated: Accessing static trait property T::$foo is deprecated, it should only be accessed on a class using the trait in /case.php on line 20
int(42)

Deprecated: Calling static trait method T::foo is deprecated, it should only be called on a class using the trait in /case.php on line 21
Foo

Deprecated: Calling static trait method T::bar is deprecated, it should only be called on a class using the trait in /case.php on line 22
CallStatic(bar)

int(42)
Foo
CallStatic(bar)
"#.as_bytes(),
        0,
    );
}

#[test]
fn version_compare_wide_components() {
    super::assert_php(
        r#"<?php
foreach ([
    ['9223372036854775807.0.0.0', '1.1.0.0-dev'],
    ['1.1.0.0-dev', '9223372036854775807.0.0.0'],
    ['4294967297', '1'],
    ['9223372036854775808', '9223372036854775807'],
    ['99999999999999999999.1', '9223372036854775807.0'],
] as [$left, $right]) {
    var_dump(version_compare($left, $right), version_compare($left, $right, '>'));
}
"#,
        b"int(1)\nbool(true)\nint(-1)\nbool(false)\nint(1)\nbool(true)\nint(0)\nbool(false)\nint(1)\nbool(true)\n",
        0,
    );
}

#[test]
fn weakmap_replace_key_value() {
    super::assert_php(
        r#"<?php
$map = new WeakMap();
$key = new stdClass();
$other = new stdClass();
$map[$other] = 1;
$map[$key] = [$other];
unset($other);
$map[$key] = 2;
var_dump(count($map), $map[$key]);

$other = new stdClass();
$map[$other] = 3;
$map[$key] = [$other];
unset($other);
unset($map[$key]);
var_dump(count($map));
"#,
        b"int(1)\nint(2)\nint(0)\n",
        0,
    );
}

#[cfg(feature = "ext-dom")]
#[test]
fn xml_name_validation() {
    super::assert_php(
        r#"<?php
$doc = new DOMDocument;
$writer = XMLWriter::toMemory();
foreach (['a:b:c', ':a', 'a:', "a\0b", "a\u{0300}", "\u{0300}", "a\u{00B7}",
          "\u{037F}", "\u{200C}", "\u{9FA5}", "\u{9FA6}", "😀", "a\xff", "a\xc0\x80", "a\u{FFFF}",
          "a\xe1J:\xbb", "a\xac5\xd0\xe4):"] as $name) {
    foreach (['createElement', 'createElementNS', 'startElement'] as $method) {
        try {
            $value = match ($method) {
                'createElement' => $doc->createElement($name)->nodeName,
                'createElementNS' => $doc->createElementNS('urn:example', $name)->nodeName,
                'startElement' => $writer->startElement($name),
            };
            var_dump($value);
        } catch (Throwable $e) {
            echo $e::class, ' ', $e->getCode(), "\n";
        }
    }
}

libxml_clear_errors();
libxml_use_internal_errors(true);
try {
    $doc->createElement("a\u{FFFF}");
} catch (DOMException $e) {
    echo $e->getCode(), "\n";
}
foreach ([libxml_get_last_error(), ...libxml_get_errors()] as $error) {
    var_dump($error->level, $error->code, $error->message);
}
libxml_use_internal_errors(false);
var_dump(libxml_get_last_error()->code);
libxml_clear_errors();
var_dump(libxml_get_last_error());
"#,
        b"string(5) \"a:b:c\"\nDOMException 14\nbool(true)\nstring(2) \":a\"\nDOMException 14\nbool(true)\nstring(2) \"a:\"\nDOMException 14\nbool(true)\nstring(1) \"a\"\nstring(1) \"a\"\nbool(true)\nstring(3) \"a\xcc\x80\"\nstring(3) \"a\xcc\x80\"\nbool(true)\nDOMException 5\nDOMException 14\nValueError 0\nstring(3) \"a\xc2\xb7\"\nstring(3) \"a\xc2\xb7\"\nbool(true)\nDOMException 5\nDOMException 14\nValueError 0\nDOMException 5\nDOMException 14\nValueError 0\nstring(3) \"\xe9\xbe\xa5\"\nstring(3) \"\xe9\xbe\xa5\"\nbool(true)\nDOMException 5\nDOMException 14\nValueError 0\nDOMException 5\nDOMException 14\nValueError 0\nstring(2) \"a\xff\"\nstring(2) \"a\xff\"\nbool(true)\n\nWarning: DOMDocument::createElement(): Char 0x0 out of allowed range in /case.php on line 10\nstring(3) \"a\xc0\x80\"\n\nWarning: DOMDocument::createElementNS(): Char 0x0 out of allowed range in /case.php on line 11\n\nWarning: DOMDocument::createElementNS(): Char 0x0 out of allowed range in /case.php on line 11\nstring(3) \"a\xc0\x80\"\n\nWarning: XMLWriter::startElement(): Char 0x0 out of allowed range in /case.php on line 12\nbool(true)\n\nWarning: DOMDocument::createElement(): Char 0xFFFF out of allowed range in /case.php on line 10\nDOMException 5\n\nWarning: DOMDocument::createElementNS(): Char 0xFFFF out of allowed range in /case.php on line 11\nDOMException 14\n\nWarning: XMLWriter::startElement(): Char 0xFFFF out of allowed range in /case.php on line 12\nValueError 0\nstring(5) \"a\xe1J:\xbb\"\nDOMException 5\nbool(true)\nstring(7) \"a\xac5\xd0\xe4):\"\nDOMException 5\nbool(true)\n5\nint(3)\nint(9)\nstring(33) \"Char 0xFFFF out of allowed range\n\"\nint(3)\nint(9)\nstring(33) \"Char 0xFFFF out of allowed range\n\"\nint(9)\nbool(false)\n",
        0,
    );
}

#[cfg(all(feature = "ext-dom", feature = "ext-xsl"))]
#[test]
fn xsl_namespace_callback_clone() {
    super::assert_php(
        r#"<?php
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
"#,
        b"string(26) \"xmlns:local urn:test input\"\n",
        0,
    );
}
