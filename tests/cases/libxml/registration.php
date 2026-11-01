<?php
var_dump(extension_loaded('libxml'));
var_dump(extension_loaded('LIBXML'));
var_dump(phpversion('libxml'));
var_dump(get_extension_funcs('libxml'));
$r = new ReflectionExtension('libxml');
var_dump($r->getName());
var_dump($r->getVersion());
var_dump(LIBXML_VERSION, LIBXML_DOTTED_VERSION, LIBXML_LOADED_VERSION);
var_dump(in_array('libxml', get_loaded_extensions(), true));
