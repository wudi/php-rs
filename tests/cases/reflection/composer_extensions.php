<?php
// requires: ctype iconv mbstring
foreach (['ctype', 'ICONV', 'MbString', 'Session'] as $extension) {
    var_dump(extension_loaded($extension));
}
foreach (['mysqlnd', 'pdo_mysql', 'lexbor', 'Zend OPcache'] as $extension) {
    $reflection = new ReflectionExtension($extension);
    var_dump($reflection->getName(), $reflection->getVersion(), $reflection->getDependencies());
}
var_dump(phpversion('mysqlnd'));
(new ReflectionExtension('mysqlnd'))->info();
