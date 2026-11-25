<?php
// INI ownership and canonical registration order use the same module registry.
var_dump(ini_get_all('iconv', false));
foreach (['dom', 'intl', 'ftp', 'pgsql', 'Core'] as $name) {
    $functions = get_extension_funcs($name);
    echo $name, ':', json_encode($functions), "\n";
    echo 'reflection:', json_encode(array_keys((new ReflectionExtension($name))->getFunctions())), "\n";
}
