<?php
// internal errors OFF: warnings still go to output exactly as before
$d = new DOMDocument;
var_dump($d->loadXML('<a><b></a>'));
var_dump(libxml_get_errors());
var_dump(libxml_get_last_error());

// LibXMLError has no constants of its own
$r = new ReflectionClass('LibXMLError');
var_dump($r->getConstants());
var_dump(get_class_vars('LibXMLError'));
var_dump(LIBXML_ERR_NONE, LIBXML_ERR_WARNING, LIBXML_ERR_ERROR, LIBXML_ERR_FATAL);
$e = new LibXMLError;
var_dump($e);
