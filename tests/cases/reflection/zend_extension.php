<?php
// ReflectionZendExtension: no zend extension is loaded, so every name is
// reported as missing (NUL bytes included)
try {
    new ReflectionZendExtension("foo\0bar");
} catch (ReflectionException $e) {
    echo $e->getMessage(), "\n";
}
var_dump((new ReflectionClass('ReflectionZendExtension'))->getName());
var_dump((new ReflectionClass('ReflectionZendExtension'))->isInstantiable());
