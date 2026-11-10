<?php
// zend_is_auto_global only calls the create hook for an inactive auto-global.
// Assigning $_REQUEST/$_ENV in the main script activates them, so a later
// include/eval that first names the superglobal must not rebuild the value
// from $_GET/$_POST/$_COOKIE (WordPress's wp_magic_quotes does exactly this).
$_GET = array('a' => '1');
$_POST = array();
$_COOKIE = array();
$_REQUEST = array('a' => '1', 'extra' => 'kept');
eval('var_dump($_REQUEST);');
var_dump($_REQUEST);

$_ENV = array('mine' => 'yes');
eval('var_dump($_ENV);');
var_dump($_ENV);
