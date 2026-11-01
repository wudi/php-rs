<?php
libxml_use_internal_errors(true);
$xp = new XSLTProcessor;
var_dump($xp->importStylesheet(new SimpleXMLElement('<a/>')));
foreach (libxml_get_errors() as $e) {
    var_dump($e->level, $e->code, $e->column, $e->message, $e->file, $e->line);
}
libxml_clear_errors();

// SimpleXML xpath errors go through the same list
$s = simplexml_load_string('<a/>');
var_dump($s->xpath('//['));
foreach (libxml_get_errors() as $e) {
    var_dump($e->level, $e->code, $e->message);
}
