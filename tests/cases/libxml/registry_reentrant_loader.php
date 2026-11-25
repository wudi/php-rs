<?php
// requires: libxml SimpleXML
// A loader may reenter the XML parser before the outer parse has returned.
// Each parse owns its saved generic-error state; the outer scope is restored.
libxml_set_external_entity_loader(function ($public, $system, $context) {
    $nested = simplexml_load_string('<inner>resolved</inner>');
    $stream = fopen('php://memory', 'r+');
    fwrite($stream, (string) $nested);
    rewind($stream);
    return $stream;
});
$outer = simplexml_load_string(
    '<!DOCTYPE r [<!ENTITY ext SYSTEM "urn:extension-fixture">]><r>&ext;</r>',
    'SimpleXMLElement',
    LIBXML_NOENT
);
echo (string) $outer, "\n";
libxml_set_external_entity_loader(null);
libxml_use_internal_errors(true);
var_dump(simplexml_load_string('<broken>'));
echo count(libxml_get_errors()) > 0 ? "errors captured\n" : "missing errors\n";
libxml_clear_errors();
var_dump(libxml_get_errors());
