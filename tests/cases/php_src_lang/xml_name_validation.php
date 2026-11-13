<?php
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
