<?php
// requires: pdo_mysql
// A driver class belongs to its extension, while PDO's base classes stay in PDO.
foreach (['PDO', 'pdo_mysql'] as $module) {
    $extension = new ReflectionExtension($module);
    echo $extension->getName(), ':', json_encode($extension->getClassNames()), "\n";
}
$driver = new ReflectionClass(Pdo\Mysql::class);
var_dump($driver->getExtensionName(), $driver->isInternal());
