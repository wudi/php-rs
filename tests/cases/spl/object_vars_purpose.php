<?php
// spl_fixedarray_object_get_properties_for drops the elements only for
// ZEND_PROP_PURPOSE_GET_OBJECT_VARS; spl_array_get_properties_for hands back
// the backing store only for ARRAY_CAST/VAR_EXPORT/JSON. Everything else falls
// through to zend_std_get_properties_for.
$ao = new ArrayObject(['x' => 1]);
$ao->foo = 2;
var_dump(get_object_vars($ao));
var_dump(count(get_object_vars($ao)));
var_dump((array) $ao);
var_dump(json_encode($ao));

$f = new SplFixedArray(2);
$f[0] = 'a';
var_dump(get_object_vars($f));
var_dump((array) $f);

class Sub extends ArrayObject {}
$s = new Sub(['y' => 3]);
$s->bar = 4;
var_dump(get_object_vars($s));

class FSub extends SplFixedArray {}
$g = new FSub(1);
$g[0] = 'z';
var_dump(get_object_vars($g));
