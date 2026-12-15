<?php
// the reflected extension/class/interface/constant registry, as MINIT filled it
require __DIR__ . '/module_label.inc';
echo implode(",", array_map("moduleLabel", get_loaded_extensions(true))), "\n";
var_dump(count(get_loaded_extensions()));
define("USER_CONST", "test");
var_dump(count(get_defined_constants()));
var_dump(count(get_defined_constants(true)));

class UserClass {
}

interface UserIface {
}

trait UserTrait {
}

$classes = get_declared_classes();
var_dump(end($classes));
var_dump(array_slice(get_declared_interfaces(), -1));
var_dump(get_declared_traits());

var_dump(count(get_extension_funcs("standard")));
var_dump(count(get_extension_funcs("zend")));
var_dump(get_extension_funcs("Reflection"));
var_dump(get_extension_funcs("nonesuch"));
