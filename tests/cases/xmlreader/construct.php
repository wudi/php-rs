<?php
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
