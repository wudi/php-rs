<?php
// The object handles var_dump prints: SimpleXML views take store slots in the
// order Zend allocates and frees them. A chain fetch frees each intermediate
// view as soon as the next fetch has read it, foreach's wrapper slot is taken
// before rewind() builds the first child, and the get_properties table stays
// on the object (so an array cast's views outlive the cast).
$xml = '<people><person name="Joe"></person><person name="Boe"/></people>';
$p = simplexml_load_string($xml);

var_dump($p->person['name']);
$p->person[0]['name'] = $p->person[0]['name'] . 'Foo';
var_dump($p->person[0]['name']);
$p->person[0]['name'] .= 'Bar';
var_dump($p->person[0]['name']);

foreach ($p->person as $one) {
    var_dump($one, $one['name']);
}
unset($one);

// the array cast caches its table on the object
$cast = (array) $p;
var_dump($cast);
var_dump((array) $p);
unset($cast);

// a second dump of the same tree reuses the handles the first one freed
var_dump($p->person);

// an uninitialized view: GET_NODE throws, then the value check chains its
// own TypeError over that Error (gh12929)
$u = new SimpleXMLElement('<a/>');
$plain = new SimpleXMLElement('<a/>');
try {
    (function () {
        $o = new ReflectionClass(SimpleXMLElement::class);
        $fresh = $o->newInstanceWithoutConstructor();
        $fresh->foo = fopen('php://memory', 'r');
    })();
} catch (Throwable $e) {
    echo get_class($e), ': ', $e->getMessage(), "\n";
}
?>
