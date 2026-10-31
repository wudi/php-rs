<?php
// libxml_use_internal_errors() routes every parse path into the error list
var_dump(libxml_use_internal_errors());
var_dump(libxml_use_internal_errors(true));
var_dump(libxml_use_internal_errors());

$d = new DOMDocument;
var_dump($d->loadXML('<a><b></a>'));
$errors = libxml_get_errors();
var_dump(count($errors));
foreach ($errors as $e) {
    var_dump(get_class($e));
    var_dump($e->level, $e->code, $e->column, $e->message, $e->file, $e->line);
}
var_dump(libxml_get_last_error()->code);
libxml_clear_errors();
var_dump(libxml_get_errors());
var_dump(libxml_get_last_error());

// ext/xml and XMLReader share the same list
$p = xml_parser_create();
var_dump(xml_parse($p, '<a><b></a>', true));
var_dump(count(libxml_get_errors()));
libxml_clear_errors();

$r = new XMLReader;
var_dump($r->XML('<a><b></a>'));
while ($r->read()) {
}
var_dump(count(libxml_get_errors()));
libxml_clear_errors();

// schema validation errors land there too
$d2 = new DOMDocument;
$d2->loadXML('<a/>');
$schema = '<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="b"/></xs:schema>';
var_dump($d2->schemaValidateSource($schema));
foreach (libxml_get_errors() as $e) {
    var_dump($e->level, $e->code, $e->message);
}

var_dump(libxml_use_internal_errors(false));
var_dump(libxml_get_errors());
