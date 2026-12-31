#[cfg(feature = "ext-xmlreader")]
#[test]
fn construct() {
    super::Case::new(
        "xmlreader/construct.php",
        r#"<?php
// ---------------- the four factory forms ----------------
$xml = '<?xml version="1.0"?><a><b x="2">t</b></a>';

$r = XMLReader::fromString($xml);
while ($r->read()) {
    echo $r->name, '/', $r->depth, ' ', $r->readOuterXml(), "\n";
}
$r->close();

$r = new XMLReader();
$r->XML($xml);
$r->read();
echo $r->name, ' ', $r->readInnerXml(), "\n";
$r->close();

$h = fopen('php://memory', 'w+');
fwrite($h, $xml);
rewind($h);
$r = XMLReader::fromStream($h);
$r->read();
echo $r->name, ' ', $r->readString(), "\n";
$r->close();
fclose($h);

// ---------------- a subclass constructor runs, and can refuse ----------------
class Refuses extends XMLReader
{
    public function __construct()
    {
        throw new Error('nope');
    }
}
try {
    Refuses::fromString($xml);
} catch (Error $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}

class Sub extends XMLReader
{
    public $tag = 'sub';
}
$s = Sub::fromString($xml);
var_dump($s instanceof Sub, $s->tag);
$s->read();
echo $s->name, "\n";

// ---------------- argument errors ----------------
$r = new XMLReader();
try {
    $r->open("a\0b");
} catch (ValueError $e) {
    echo 'ValueError: ', $e->getMessage(), "\n";
}
try {
    $r->open($xml, "no such encoding");
} catch (ValueError $e) {
    echo 'ValueError: ', $e->getMessage(), "\n";
}
var_dump($r->read());
"#,
    )
    .check(
        r#"a/0 <a><b x="2">t</b></a>
b/1 <b x="2">t</b>
#text/2 t
b/1 <b x="2"/>
a/0 <a/>
a <b x="2">t</b>
a t
Error: nope
bool(true)
string(3) "sub"
a
ValueError: XMLReader::open(): Argument #1 ($uri) must not contain any null bytes
ValueError: XMLReader::open(): Argument #2 ($encoding) must be a valid character encoding

Fatal error: Uncaught Error: Data must be loaded before reading in Standard input code:61
Stack trace:
#0 Standard input code(61): XMLReader->read()
#1 {main}
  thrown in Standard input code on line 61
"#
        .as_bytes(),
        255,
    );
}

#[cfg(feature = "ext-xmlreader")]
#[test]
fn read() {
    super::Case::new("xmlreader/read.php", r#"<?php
// ---------------- a file source, read to the end ----------------
$path = tempnam(sys_get_temp_dir(), 'xmlrw');
file_put_contents($path, '<root xmlns:x="urn:x"><x:k a="1">t</x:k><!--c--><?pi go?></root>');

$r = new XMLReader();
var_dump($r->open($path));
echo $r->baseURI === $path ? "base ok\n" : "base {$r->baseURI}\n";
while ($r->read()) {
    echo $r->nodeType, ' ', $r->name, ' ', json_encode($r->value), ' ',
        json_encode($r->getAttribute('a')), ' ', $r->isEmptyElement ? 'empty' : '-', "\n";
}
var_dump($r->read());
$r->close();

// ---------------- expand() over a document-less copy ----------------
$r = XMLReader::fromUri($path);
$r->read();
$r->read();
$node = $r->expand();
var_dump($node instanceof DOMNode, $node->nodeName, $node->textContent);
$r->close();

// ---------------- a missing file ----------------
$r = new XMLReader();
var_dump($r->open(__DIR__ . '/missing.xml'));
$r->close();

// ---------------- the source stream must survive fclose() ----------------
$r = new XMLReader();
$r->open($path);
$res = end(get_resources());
var_dump(get_resource_type($res));
var_dump(@fclose($res));

unlink($path);
"#)
        .with_script()
        .check(b"bool(true)\nbase \n1 root \"\" null -\n1 x:k \"\" \"1\" -\n3 #text \"t\" null -\n15 x:k \"\" \"1\" -\n8 #comment \"c\" null -\n7 pi \"go\" null -\n15 root \"\" null -\nbool(false)\nbool(true)\nstring(3) \"x:k\"\nstring(1) \"t\"\n\nWarning: XMLReader::open(): Unable to open source data in @SCRIPT@ on line 26\nbool(false)\n\nNotice: Only variables should be passed by reference in @SCRIPT@ on line 32\nstring(6) \"stream\"\nbool(false)\n", 0);
}
