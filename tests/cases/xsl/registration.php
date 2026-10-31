<?php
// requires: xsl
var_dump(extension_loaded('xsl'));
var_dump(in_array('xsl', get_loaded_extensions(), true));
var_dump(phpversion('xsl'));
var_dump(get_extension_funcs('xsl'));
$r = new ReflectionExtension('xsl');
var_dump($r->getVersion());
var_dump($r->getName());
var_dump((new ReflectionClass('XSLTProcessor'))->getExtensionName());
var_dump(LIBXSLT_DOTTED_VERSION);
var_dump(XSL_SECPREF_DEFAULT, XSL_CLONE_NEVER);
