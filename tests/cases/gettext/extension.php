<?php
// requires: gettext

// ---- the module surface
var_dump(extension_loaded('gettext'));
var_dump(extension_loaded('GetText'));
var_dump(phpversion('gettext'));
var_dump(in_array('gettext', get_loaded_extensions(), true));

// `get_extension_funcs()` lists ext_functions in registration order, which is
// also the order ReflectionExtension::getFunctions() uses
var_dump(get_extension_funcs('gettext'));
var_dump(array_keys((new ReflectionExtension('gettext'))->getFunctions()));
var_dump((new ReflectionExtension('gettext'))->getVersion());
var_dump((new ReflectionExtension('gettext'))->info());

// the extension record: module number, function list and MINFO table
echo new ReflectionExtension('gettext'), "\n";

// ---- reflection reports each function's owning module and registered signature
foreach (get_extension_funcs('gettext') as $name) {
    $r = new ReflectionFunction($name);
    printf(
        "%s: %s %d/%d %s\n",
        $name,
        $r->getExtensionName(),
        $r->getNumberOfParameters(),
        $r->getNumberOfRequiredParameters(),
        $r->getReturnType()
    );
}

// `_` is an alias of gettext() under its own name
echo new ReflectionFunction('_'), "\n";
var_dump((new ReflectionFunction('_'))->getParameters()[0]->getName());
var_dump((new ReflectionFunction('textdomain'))->getParameters()[0]->allowsNull());
var_dump((new ReflectionFunction('bindtextdomain'))->getParameters()[1]->allowsNull());
var_dump((new ReflectionFunction('bind_textdomain_codeset'))->getParameters()[1]->allowsNull());
var_dump((new ReflectionFunction('dcngettext'))->getParameters()[4]->getName());

// gettext is not a functions-of-every-extension guess
var_dump(in_array('gettext', get_extension_funcs('readline'), true));
