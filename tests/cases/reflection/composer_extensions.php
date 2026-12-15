<?php
// requires: ctype iconv mbstring
require __DIR__ . '/module_label.inc';
foreach (['ctype', 'ICONV', 'MbString', 'Session'] as $extension) {
    var_dump(extension_loaded($extension));
}
foreach (['mysqlnd', 'pdo_mysql', 'lexbor', opcache_get_configuration()['version']['opcache_product_name']] as $extension) {
    $reflection = new ReflectionExtension($extension);
    var_dump(moduleLabel($reflection->getName()), $reflection->getVersion(), $reflection->getDependencies());
}
var_dump(phpversion('mysqlnd'));
(new ReflectionExtension('mysqlnd'))->info();
