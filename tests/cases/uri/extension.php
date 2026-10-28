<?php
// ext/uri registers no functions; check extension introspection and that
// unrelated operator/compare paths are untouched
var_dump(extension_loaded('uri'), phpversion('uri'));
var_dump(get_extension_funcs('uri'));
var_dump(in_array('uri', get_loaded_extensions(), true));
var_dump(class_exists('Uri\Rfc3986\Uri'), interface_exists('Uri\UriException'));
var_dump(function_exists('uri_parse'));

$a = [1, 2];
$b = [3];
var_dump($a + $b, $a == $b, $a <=> $b);
$x = new ArrayObject([1]);
$y = new ArrayObject([1]);
var_dump($x == $y, $x <=> $y, (clone $x) == $x);
