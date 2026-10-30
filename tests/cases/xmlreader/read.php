<?php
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
