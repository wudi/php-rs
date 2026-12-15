<?php
// Every reported PHP module has one identity and version across introspection.
require __DIR__ . '/module_label.inc';
echo implode(',', array_map('moduleLabel', get_loaded_extensions())), "\n";
echo implode(',', array_map('moduleLabel', get_loaded_extensions(true))), "\n";
foreach (get_loaded_extensions() as $name) {
    $upper = strtoupper($name);
    $extension = new ReflectionExtension($upper);
    var_dump(
        moduleLabel($name),
        extension_loaded($name),
        extension_loaded($upper),
        moduleLabel($extension->getName()),
        $extension->getName() === $name,
        phpversion($upper),
        $extension->getVersion()
    );
}

// Only get_extension_funcs accepts the legacy alias for Core.
var_dump(get_extension_funcs('zend') === get_extension_funcs('Core'));
foreach (['', 'zend', 'opcache-missing', 'unknown-extension', "json\0tail", "json\0"] as $name) {
    var_dump(extension_loaded($name), phpversion($name));
    if ($name !== 'zend') {
        var_dump(get_extension_funcs($name));
    }
    try {
        new ReflectionExtension($name);
    } catch (ReflectionException $e) {
        echo $e->getMessage(), "\n";
    }
}

// JSON's native table is installed through its extension definition.
var_dump(json_decode(json_encode(['registered' => true]), true));
var_dump((new ReflectionFunction('json_encode'))->getExtensionName());
